## IMPROVEMENT
### DONE:
- For the searh: open a modal instead of the sidebar **DONE**
- add filter to search: include, exclude, open editor **IN PROGRESS**
- add create file/folder in file search if file don't exist**DONE**
- go to file for file search and global search **DONE**
- [lsp:python] 2026-10-07 09:18:20,438 India Standard Time - WARNING - pylsp_jsonrpc.endpoint - Received cancel notification for unknown message id 2 **SOLVED**
- left: keyboard shortcut **DONE**, terminal **DONE**, lsp **DONE**, git **DONE**,
- folder change: check if path is rootPath. **DONE**
- test dialog for file system content change while file is dirty in app. **DONE**
- node: ctrl+a, ctrl+c, ctrl+v **DONE**
- editor tab drag and drop **DONE**
- add rename delete copy move node **DONE**
- add node drag and drop , change is expanded to true after a given delay hover folder to drop.**DONE**
- reshape node store, store should manage UI only, not monaco model creation **DONE**
- diff is specialized, it is made for commit only. make more generalized.**DONE**

- add menu directive **DONE**
- check git blame **DONE**
- system logs. **DONE**
- create ide icon **DONE**
- terminal creation sync **DONE**
- Redesign the note, the actual note is too much for the IDE **DONE**
- App redesign **DONE**
- Setting **DONE**
- store setting values
- add persistance
- *FIXED*: ctrl+s don't set dirty state to false on diff tab, while the content have been saved in file monaco model and file disk.
- let the user add python code to set their own agentic ai workflow.
- define which script is running
- Integrate agentic ai
- v2 priority: text editor theme
- ignored boolean on nodes 
- *FIXED*: Monaco diff editor, text selection not highlighted on line that differentiate the two text.
- *FIXED* Git blame inline text issue
- *FIxed* cancelling ask save dialog don't discrad changes
- highlight unsaved file.
- save state after app close.
- add git graph
- add temp opened tab
- lsp dict [temp list only,  need update]
- add lsp installation process

### PROCESSED:


### REVIEW:
- lsp note: stop lsp on folder change.*REVIEW*


### TODO:
- add sandbox AI *AFTER THE AGENT AI* (Not decided yet)
- add right click option, ...right click action attach to task

- remove deleted folder from opened folder history, display only.

- save file as
- workspace reset after selecting
- documentation model, for every change made, the model will update the documentation(it is not app documetion, it's functions documention). this documention will then serve as base for coding agent. It should be coupled with git.

- Git graph add tag
- complete code map  ->  set ast search, picker
- update the default workflow
- add create file capabilities in SDK
- brainstorming and planning chat
- persist chat data
- tree-sitter grammar dict and installation

- update notification design.
- remove unnecessary notification
- notification dialog- inflight and persistant notification
- auto delete notification if concern is resolved
- add loader

- identify error type=> tauri message or simple notification
- update shortcut, example: delete key should delete note if focus is on note. 
- add shortcut setting, overwrite default
- hide in git graph agent commit(detached commit)
- licence verification before bundling package
### ADDITION
- add restapi interaction as new functionality *LOW PRIORITY*
- Add dev container


### NEXT PRIORITY
- Focus on run patch, default workflow improvement, chat, notification reorganization
- Integrate summary generator