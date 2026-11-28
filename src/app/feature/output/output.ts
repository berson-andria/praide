import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  afterNextRender,
  effect,
  inject,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { LogView, createLogView } from './output-view';
import {
  OUTPUT_CHANNELS,
  OUTPUT_LEVELS,
  OutputChannelId,
  OutputEntry,
  OutputLevel,
  levelRank,
} from './output.model';
import { OutputService } from './output.service';

@Component({
  selector: 'app-output',
  standalone: true,
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div class="bar">
      <select class="select" aria-label="Output channel" (change)="onChannel($event)">
        @for (c of channels; track c.id) {
          <option [value]="c.id" [selected]="c.id === output.active()">{{ c.label }}</option>
        }
      </select>
      <select
        class="select level"
        aria-label="Minimum level"
        title="Show this level and above"
        (change)="onLevel($event)"
      >
        @for (l of levels; track l) {
          <option [value]="l" [selected]="l === output.minLevel()">{{ l }}</option>
        }
      </select>
      <span class="spacer"></span>
      <button
        type="button"
        class="btn"
        title="Lock scrolling"
        [attr.aria-pressed]="locked()"
        (click)="locked.set(!locked())"
      >
        Lock
      </button>
      <button type="button" class="btn" title="Clear this channel" (click)="onClear()">
        Clear
      </button>
    </div>
    <div class="body">
      <div #host class="host"></div>
      @if (placeholder(); as text) {
        <p class="empty">{{ text }}</p>
      }
    </div>
  `,
  styles: [
    `
      :host {
        flex: 1;
        display: flex;
        flex-direction: column;
        min-width: 0;
        min-height: 0;
        overflow: hidden;
      }
      .bar {
        display: flex;
        align-items: center;
        gap: 8px;
        flex: none;
        height: 30px;
        padding: 0 8px;
        border-bottom: 1px solid var(--color-divider);
      }
      .spacer {
        flex: 1;
      }
      .select {
        padding: 2px 6px;
        border: 1px solid var(--color-border);
        border-radius: 4px;
        background: transparent;
        color: var(--color-text-secondary);
        font: inherit;
        outline: none;
      }
      .select.level {
        text-transform: capitalize;
      }
      .select:focus-visible {
        border-color: var(--color-status-running);
      }
      .select option {
        background: var(--color-surface-raised);
        color: var(--color-text-primary);
      }
      .btn {
        padding: 2px 8px;
        border: 0;
        border-radius: 4px;
        background: transparent;
        color: var(--color-text-muted);
        font: inherit;
        cursor: pointer;
      }
      .btn:hover,
      .btn[aria-pressed='true'] {
        color: var(--color-text-primary);
      }
      .btn[aria-pressed='true'] {
        background: var(--color-surface-raised);
      }
      .body {
        position: relative;
        flex: 1;
        min-height: 0;
      }
      .host {
        position: absolute;
        inset: 0;
      }
      .empty {
        position: absolute;
        inset: 0;
        margin: 0;
        padding-top: 24px;
        text-align: center;
        color: var(--color-text-muted);
        pointer-events: none;
      }
    `,
  ],
})
export class OutputPanel {
  protected readonly output = inject(OutputService);
  protected readonly channels = OUTPUT_CHANNELS;
  protected readonly levels = OUTPUT_LEVELS;
  protected readonly locked = signal(false);
  protected readonly placeholder = signal<string | null>('No output yet.');

  private readonly host = viewChild.required<ElementRef<HTMLElement>>('host');
  private readonly view = signal<LogView | null>(null);
  private destroyed = false;

  // What the view currently shows. Anything that differs triggers a full rebuild;
  // otherwise only entries newer than `seen` are appended.
  private rendered?: { channel: OutputChannelId; min: OutputLevel; epoch: number };
  private seen = 0;
  private anyEntries = false;

  constructor() {
    afterNextRender(() => void this.init());

    effect(() => {
      const view = this.view();
      if (!view) return;
      const channel = this.output.active();
      const min = this.output.minLevel();
      const epoch = this.output.epoch(channel)();
      this.output.version(channel)(); // dependency: new entries arrived
      untracked(() => this.sync(view, channel, min, epoch));
    });

    effect(() => this.view()?.setLocked(this.locked()));

    inject(DestroyRef).onDestroy(() => {
      this.destroyed = true;
      this.view()?.dispose();
    });
  }

  protected onChannel(event: Event): void {
    const id = (event.target as HTMLSelectElement).value;
    const known = OUTPUT_CHANNELS.find((c) => c.id === id);
    if (known) this.output.show(known.id);
  }

  protected onLevel(event: Event): void {
    const level = (event.target as HTMLSelectElement).value as OutputLevel;
    if (OUTPUT_LEVELS.includes(level)) this.output.minLevel.set(level);
  }

  /** Clears ONLY the channel that is showing. */
  protected onClear(): void {
    this.output.clear(this.output.active());
  }

  private async init(): Promise<void> {
    const view = await createLogView(this.host().nativeElement);
    if (this.destroyed) {
      view.dispose(); // the panel was closed while Monaco was loading
      return;
    }
    this.view.set(view);
  }

  private sync(view: LogView, channel: OutputChannelId, min: OutputLevel, epoch: number): void {
    const keep = (e: OutputEntry) => levelRank(e.level) >= levelRank(min);
    const r = this.rendered;

    if (r && r.channel === channel && r.min === min && r.epoch === epoch) {
      const fresh = this.output.read(channel, this.seen);
      if (fresh.length > 0) {
        this.seen = fresh.at(-1)?.seq ?? this.seen;
        this.anyEntries = true;
        view.append(fresh.filter(keep));
      }
    } else {
      const all = this.output.read(channel);
      this.seen = all.at(-1)?.seq ?? 0;
      this.anyEntries = all.length > 0;
      view.reset(all.filter(keep));
      this.rendered = { channel, min, epoch };
    }

    this.placeholder.set(
      !view.isEmpty()
        ? null
        : this.anyEntries
          ? 'Nothing at this level or above.'
          : 'No output yet.',
    );
  }
}
