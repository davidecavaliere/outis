import { AsyncPipe } from '@angular/common';
import {
  afterRenderEffect,
  Component,
  ElementRef,
  inject,
  input,
  signal,
  viewChild,
} from '@angular/core';
import { combineLatest, map } from 'rxjs';
import { MarkPipe, NamePipe, StampPipe } from '../../pipes/pipes';
import { AppStore } from '../../store/app.store';
import { Message } from '../../store/state';

interface Line {
  day: string | null;
  message: Message;
}

/** The open conversation, the TUI's way: `14:05   bob │ text ●`. */
@Component({
  selector: 'o-conversation',
  imports: [AsyncPipe, MarkPipe, NamePipe, StampPipe],
  templateUrl: './conversation.html',
  styleUrl: './conversation.scss',
  host: { class: 'o-panel fx-flex fx-flex-col', '[class.focused]': 'focused()' },
})
export class Conversation {
  private readonly store = inject(AppStore);
  readonly focused = input(false);
  readonly draft = signal('');
  private readonly scroller = viewChild<ElementRef<HTMLElement>>('scroller');
  private readonly composer = viewChild<ElementRef<HTMLTextAreaElement>>('composer');

  readonly open$ = combineLatest([
    this.store.select((s) => s.active),
    this.store.select((s) => s.conversations),
  ]).pipe(map(([active, conversations]) => (active ? conversations[active] ?? null : null)));

  readonly lines$ = this.open$.pipe(map((c) => (c ? withDays(c.messages) : [])));
  readonly details$ = this.store.select((s) => s.details);
  readonly conn$ = this.store.select((s) => s.conn);
  readonly error$ = this.store.select((s) => s.error);
  readonly me$ = this.store.select((s) => s.device?.address ?? '');

  constructor() {
    // New lines scroll into view, as a terminal does.
    afterRenderEffect(() => {
      const el = this.scroller()?.nativeElement;
      if (el) el.scrollTop = el.scrollHeight;
    });
  }

  focusComposer(): void {
    this.composer()?.nativeElement.focus();
  }

  onKey(event: KeyboardEvent): void {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      this.submit();
    }
  }

  submit(): void {
    const text = this.draft().trim();
    if (!text) return;
    this.store.dispatch('send', text);
    this.draft.set('');
  }

  copyMine(): void {
    this.store.dispatch('copy', 'mine');
  }

  back(): void {
    this.store.dispatch('open', '');
  }

  newConversation(): void {
    this.store.dispatch('openPrompt', 'new');
  }
}

/** Messages with a `─── Sat 6 Dec 2026 ───` line where the day changes. */
export function withDays(messages: Message[]): Line[] {
  let last = '';
  return messages.map((message) => {
    const day = new Date(message.sentAt * 1000).toLocaleDateString([], {
      weekday: 'short',
      day: 'numeric',
      month: 'short',
      year: 'numeric',
    });
    const line = { day: day === last ? null : day, message };
    last = day;
    return line;
  });
}
