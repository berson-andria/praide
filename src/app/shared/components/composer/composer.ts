import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  effect,
  input,
  model,
  output,
  signal,
  untracked,
  viewChild,
} from '@angular/core';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { lucideArrowUp, lucidePaperclip } from '@ng-icons/lucide';

/** Lines the field grows to before it scrolls. */
const MAX_LINES = 8;

/**
 * Feedback composer for a task run.
 *
 * One row while the text fits on a line: [attach] [field] [send].
 * When the text wraps (or has a line break) the field takes the full width and
 * the buttons drop to a row below. It goes back to one row only when emptied,
 * so it cannot flip between layouts while the person is typing.
 *
 * It owns no run logic. The parent decides when it is disabled and what the
 * placeholder says (e.g. "Keep or discard the latest response first").
 */
@Component({
  selector: 'composer',
  standalone: true,
  imports: [NgIcon],
  providers: [provideIcons({ lucideArrowUp, lucidePaperclip })],
  templateUrl: './composer.html',
  styleUrl: './composer.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class Composer {
  /** The draft. Use as [(value)]="draftSignal". */
  readonly value = model('');
  readonly disabled = input(false);
  readonly placeholder = input('Send feedback to the agent');

  readonly send = output<void>();
  readonly attach = output<void>();

  private readonly field = viewChild.required<ElementRef<HTMLTextAreaElement>>('field');
  protected readonly multiline = signal(false);
  protected readonly canSend = computed(() => !this.disabled() && this.value().trim().length > 0);

  constructor() {
    // Re-measure on any change from outside too (draft cleared after sending, task switched).
    effect(() => {
      this.value();
      this.multiline();
      untracked(() => queueMicrotask(() => this.fit()));
    });
  }

  focus(): void {
    this.field().nativeElement.focus();
  }

  protected onInput(event: Event): void {
    this.value.set((event.target as HTMLTextAreaElement).value);
  }

  protected onEnter(event: Event): void {
    const key = event as KeyboardEvent;
    if (key.shiftKey || key.isComposing) return;
    key.preventDefault();
    this.submit();
  }

  protected submit(): void {
    if (this.canSend()) this.send.emit();
  }

  private fit(): void {
    const el = this.field().nativeElement;
    if (!this.value()) this.multiline.set(false);

    el.style.height = 'auto';
    const lineHeight = parseFloat(getComputedStyle(el).lineHeight) || 22;
    const max = lineHeight * MAX_LINES;
    const full = el.scrollHeight;
    el.style.height = `${Math.min(full, max)}px`;
    el.style.overflowY = full > max ? 'auto' : 'hidden';

    if (!this.multiline() && full > lineHeight * 1.5) this.multiline.set(true);
  }
}
