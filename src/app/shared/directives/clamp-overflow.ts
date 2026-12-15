import { DestroyRef, Directive, ElementRef, inject, signal } from '@angular/core';

/**
 * Tells whether a line-clamped text actually has more lines than the clamp shows, so "Show more"
 * only appears when it would do something. It works in both states: while clamped, and after the
 * text was expanded (so "Show less" stays available).
 *
 * The clamp comes from CSS: put `--clamp-lines: N` on the element or on an ancestor and use
 * `-webkit-line-clamp: var(--clamp-lines)`. Nothing else to keep in sync.
 *
 *   <span #t="clampOverflow" clampOverflow class="text"> … </span>
 *   @if (t.overflowing()) { <button>Show more</button> }
 *
 * The element must be a block (`display: block` or `-webkit-box`), otherwise it has no height to measure.
 */
@Directive({ selector: '[clampOverflow]', exportAs: 'clampOverflow' })
export class ClampOverflow {
  private readonly el = inject<ElementRef<HTMLElement>>(ElementRef).nativeElement;

  readonly overflowing = signal(false);

  constructor() {
    // Fires once on observe, and again whenever the box changes height: width changes that re-wrap
    // the text, text edits, and the clamp being switched on or off.
    const observer = new ResizeObserver(() => this.measure());
    observer.observe(this.el);
    inject(DestroyRef).onDestroy(() => observer.disconnect());
  }

  private measure(): void {
    const style = getComputedStyle(this.el);
    const lines = Number.parseFloat(style.getPropertyValue('--clamp-lines')) || 3;
    const lineHeight = Number.parseFloat(style.lineHeight) || Number.parseFloat(style.fontSize) * 1.5;
    this.overflowing.set(this.el.scrollHeight > lineHeight * lines + 1);
  }
}
