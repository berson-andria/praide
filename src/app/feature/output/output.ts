import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  afterNextRender,
  effect,
  inject,
  input,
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

  protected readonly placeholder = signal<string | null>('No output yet.');

  private readonly host = viewChild.required<ElementRef<HTMLElement>>('host');
  private readonly view = signal<LogView | null>(null);

  readonly locked = input(false);
  private destroyed = false;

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
