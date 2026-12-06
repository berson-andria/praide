use crate::{
    services::{
        service_error::{now_ms, ChangeEvent, EventSink, ServiceError, ServiceErrorCode},
        storage::{FileRepository, Repository},
    },
    types::{
        note::{NoteAnchor, NoteItem, NoteStatus},
        task::{TaskItem, TaskStatus},
    },
};
use serde::Deserialize;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewNote {
    pub content: String,
    pub r#type: Option<String>,
    #[serde(default)]
    pub anchors: Vec<NoteAnchor>,
}

#[derive(Debug, Default, Clone)]
pub struct NotePatch {
    pub content: Option<String>,
    pub r#type: Option<Option<String>>,
}
pub struct NoteService {
    notes: FileRepository<NoteItem>,
    tasks: FileRepository<TaskItem>,
    lock: Arc<Mutex<()>>,
    sink: Box<dyn EventSink>,
}
impl NoteService {
    pub fn new(
        root: impl AsRef<Path>,
        lock: Arc<Mutex<()>>,
        sink: impl EventSink + 'static,
    ) -> Self {
        Self {
            notes: FileRepository::for_notes(&root),
            tasks: FileRepository::for_tasks(root),
            lock,
            sink: Box::new(sink),
        }
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>, ServiceError> {
        self.lock
            .lock()
            .map_err(|e| ServiceError::new(ServiceErrorCode::Io, e.to_string()))
    }
    fn emit_note(&self, n: NoteItem) {
        self.sink.emit(ChangeEvent::NoteUpdated(n));
    }
    pub fn list(&self) -> Result<super::storage::ListReport<NoteItem>, ServiceError> {
        Ok(self.notes.list()?)
    }
    pub fn get(&self, id: &str) -> Result<NoteItem, ServiceError> {
        Ok(self.notes.get(id)?)
    }
    pub(crate) fn reload_external(&self, id: &str) -> Result<bool, ServiceError> {
        let path = self.notes.path_for_reload(id)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if self.notes.is_own_write(id, None) {
                    return Ok(false);
                }
                self.notes.clear_own_write(id);
                self.sink.emit(ChangeEvent::NoteDeleted(id.into()));
                return Ok(true);
            }
            Err(e) => return Err(ServiceError::new(ServiceErrorCode::Io, e.to_string())),
        };
        let record: NoteItem = serde_json::from_slice(&bytes)
            .map_err(|e| ServiceError::new(ServiceErrorCode::Corrupt, e.to_string()))?;
        if record.id != id {
            return Err(ServiceError::new(
                ServiceErrorCode::Corrupt,
                "record id does not match file name",
            ));
        }
        if self.notes.is_own_write(id, Some(&bytes)) {
            return Ok(false);
        }
        self.notes.clear_own_write(id);
        self.sink.emit(ChangeEvent::NoteReloaded(record));
        Ok(true)
    }
    pub fn create(&self, n: NoteItem) -> Result<NoteItem, ServiceError> {
        let _g = self.lock()?;
        let n = self.notes.create(n)?;
        drop(_g);
        self.sink.emit(ChangeEvent::NoteCreated(n.clone()));
        Ok(n)
    }
    pub fn create_input(&self, input: NewNote) -> Result<NoteItem, ServiceError> {
        let mut note = NoteItem::new(input.content);
        note.r#type = input.r#type;
        note.anchors = input.anchors;
        self.create(note)
    }
    pub fn update(&self, id: &str, patch: NotePatch, rev: u64) -> Result<NoteItem, ServiceError> {
        let _g = self.lock()?;
        let mut n = self.notes.get(id)?;
        if n.rev != rev {
            return Err(ServiceError::new(
                ServiceErrorCode::StaleRev,
                "Stale revision",
            ));
        }
        if let Some(content) = patch.content {
            n.content = content;
        }
        if let Some(typ) = patch.r#type {
            n.r#type = typ;
        }
        n.updated_at = Some(now_ms());
        let n = self.notes.update(n, rev)?;
        drop(_g);
        self.emit_note(n.clone());
        Ok(n)
    }
    pub fn delete(&self, id: &str) -> Result<(), ServiceError> {
        let _g = self.lock()?;
        let tasks = self.tasks.list()?.records;
        if tasks.iter().any(|task| {
            task.status == TaskStatus::Running
                && task
                    .linked_note_ids
                    .as_ref()
                    .is_some_and(|ids| ids.iter().any(|linked_id| linked_id == id))
        }) {
            return Err(ServiceError::new(
                ServiceErrorCode::RunActive,
                "Cannot delete a linked note while a workflow run is active",
            ));
        }
        self.notes.delete(id)?;
        let mut events = Vec::new();
        for mut t in tasks {
            if t.linked_note_ids
                .as_ref()
                .is_some_and(|ids| ids.iter().any(|x| x == id))
            {
                t.linked_note_ids.as_mut().unwrap().retain(|x| x != id);
                if t.linked_note_ids.as_ref().is_some_and(Vec::is_empty) {
                    t.linked_note_ids = None;
                }
                t.updated_at = Some(now_ms());
                events.push(self.tasks.update(t.clone(), t.rev)?);
            }
        }
        drop(_g);
        self.sink.emit(ChangeEvent::NoteDeleted(id.into()));
        for t in events {
            self.sink.emit(ChangeEvent::TaskUpdated(t));
        }
        Ok(())
    }
    pub fn set_anchors(
        &self,
        id: &str,
        anchors: Vec<NoteAnchor>,
        rev: u64,
    ) -> Result<NoteItem, ServiceError> {
        let _g = self.lock()?;
        let mut n = self.notes.get(id)?;
        n.anchors = anchors;
        n.updated_at = Some(now_ms());
        let n = self.notes.update(n, rev)?;
        drop(_g);
        self.emit_note(n.clone());
        Ok(n)
    }
    pub fn set_anchor(
        &self,
        id: &str,
        anchor: Option<NoteAnchor>,
        rev: u64,
    ) -> Result<NoteItem, ServiceError> {
        self.set_anchors(id, anchor.into_iter().collect(), rev)
    }
    pub fn add_anchor(
        &self,
        id: &str,
        anchor: NoteAnchor,
        rev: u64,
    ) -> Result<NoteItem, ServiceError> {
        let mut n = self.get(id)?;
        n.anchors.push(anchor);
        self.set_anchors(id, n.anchors, rev)
    }
    pub fn remove_anchor(
        &self,
        id: &str,
        index: usize,
        rev: u64,
    ) -> Result<NoteItem, ServiceError> {
        let mut n = self.get(id)?;
        if index >= n.anchors.len() {
            return Err(ServiceError::validation("Anchor index out of range"));
        }
        n.anchors.remove(index);
        self.set_anchors(id, n.anchors, rev)
    }
    pub fn set_status(
        &self,
        id: &str,
        status: NoteStatus,
        rev: u64,
    ) -> Result<NoteItem, ServiceError> {
        let _g = self.lock()?;
        let mut n = self.notes.get(id)?;
        n.status = status;
        n.updated_at = Some(now_ms());
        let n = self.notes.update(n, rev)?;
        drop(_g);
        self.emit_note(n.clone());
        Ok(n)
    }
    pub fn toggle_status(&self, id: &str, rev: u64) -> Result<NoteItem, ServiceError> {
        let n = self.get(id)?;
        self.set_status(
            id,
            if n.status == NoteStatus::Open {
                NoteStatus::Completed
            } else {
                NoteStatus::Open
            },
            rev,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{
        service_error::{Actor, RecordingSink, ServiceErrorCode},
        task_service::TaskService,
    };
    use crate::types::task::TaskStatus;
    use std::sync::Arc;
    use tempfile::tempdir;
    #[test]
    fn remove_anchor_out_of_range_keeps_revision() {
        let d = tempdir().unwrap();
        let s = NoteService::new(d.path(), Arc::new(Mutex::new(())), RecordingSink::default());
        let n = s.create(NoteItem::new("n")).unwrap();
        assert_eq!(
            s.remove_anchor(&n.id, 0, n.rev).unwrap_err().code,
            ServiceErrorCode::Validation
        );
        assert_eq!(s.get(&n.id).unwrap().rev, n.rev);
    }
    #[test]
    fn unlink_note_requires_matching_revision() {
        let d = tempdir().unwrap();
        let lock = Arc::new(Mutex::new(()));
        let sink = RecordingSink::default();
        let notes = NoteService::new(d.path(), lock.clone(), sink.clone());
        let note = notes.create(NoteItem::new("n")).unwrap();
        let tasks = TaskService::new(d.path(), lock, sink);
        let mut t = TaskItem::new("t");
        t.linked_note_ids = Some(vec![note.id.clone()]);
        let t = tasks.create(t).unwrap();
        assert_eq!(
            tasks
                .unlink_note(&t.id, &note.id, t.rev + 1)
                .unwrap_err()
                .code,
            ServiceErrorCode::StaleRev
        );
    }
    #[test]
    fn deleting_note_unlinks_task_and_emits_each_changed_record_once() {
        let d = tempdir().unwrap();
        let lock = Arc::new(Mutex::new(()));
        let sink = RecordingSink::default();
        let notes = NoteService::new(d.path(), lock.clone(), sink.clone());
        let tasks = TaskService::new(d.path(), lock, sink.clone());
        let note = notes.create(NoteItem::new("n")).unwrap();
        let mut t = TaskItem::new("t");
        t.linked_note_ids = Some(vec![note.id.clone()]);
        let t = tasks.create(t).unwrap();
        sink.take();
        notes.delete(&note.id).unwrap();
        let events = sink.events();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e,ChangeEvent::NoteDeleted(id)if id==&note.id))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e,ChangeEvent::TaskUpdated(x)if x.id==t.id))
                .count(),
            1
        );
        assert_eq!(tasks.get(&t.id).unwrap().linked_note_ids, None);
    }
    #[test]
    fn deleting_linked_note_is_blocked_while_task_is_running() {
        let d = tempdir().unwrap();
        let lock = Arc::new(Mutex::new(()));
        let sink = RecordingSink::default();
        let notes = NoteService::new(d.path(), lock.clone(), sink.clone());
        let tasks = TaskService::new(d.path(), lock, sink);
        let note = notes.create(NoteItem::new("n")).unwrap();
        let mut item = TaskItem::new("running");
        item.linked_note_ids = Some(vec![note.id.clone()]);
        let task = tasks.create(item).unwrap();
        tasks
            .set_status(&task.id, TaskStatus::Running, task.rev, Actor::Ui)
            .unwrap();

        assert_eq!(
            notes.delete(&note.id).unwrap_err().code,
            ServiceErrorCode::RunActive
        );
        assert!(notes.get(&note.id).is_ok());
        assert!(tasks
            .get(&task.id)
            .unwrap()
            .linked_note_ids
            .unwrap()
            .contains(&note.id));
    }
}
