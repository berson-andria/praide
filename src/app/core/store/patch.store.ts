import { Injectable, computed, inject, signal } from '@angular/core';
import type { PatchSummary } from '../../shared/models/agent.model';
import { WorkApiService } from '../services/tauri/work-api.service';

export function patchKey(runId: string, patchId: string): string {
  return `${runId}/${patchId}`;
}

@Injectable({ providedIn: 'root' })
export class PatchStore {
  private readonly api = inject(WorkApiService);
  private readonly _records = signal<Record<string, PatchSummary>>({});
  private refreshPromise?: Promise<void>;
  private generation = 0;

  readonly records = this._records.asReadonly();
  readonly all = computed(() => Object.values(this.records()));

  summary(runId: string, patchId: string): PatchSummary | undefined {
    return this.records()[patchKey(runId, patchId)];
  }

  upsert(patch: PatchSummary): void {
    const incoming = { ...patch, rev: patch.rev ?? 1 };
    const key = patchKey(incoming.runId, incoming.id);
    this._records.update((records) => {
      const current = records[key];
      if (!current) return { ...records, [key]: incoming };
      if (incoming.rev <= (current.rev ?? 1)) return records;
      return { ...records, [key]: incoming };
    });
  }

  refresh(): Promise<void> {
    if (this.refreshPromise) return this.refreshPromise;
    const generation = this.generation;
    let request: Promise<void>;
    request = this.api
      .patchList()
      .then((patches) => {
        if (generation === this.generation) patches.forEach((patch) => this.upsert(patch));
      })
      .finally(() => {
        if (this.refreshPromise === request) this.refreshPromise = undefined;
      });
    this.refreshPromise = request;
    return request;
  }

  clear(): void {
    this.generation++;
    this._records.set({});
    this.refreshPromise = undefined;
  }
}
