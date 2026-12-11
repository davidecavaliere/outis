import { injector } from '@microphi/di';
import { Changes, Component, html, Input, OnChanges, OnDestroy, OnViewInit, ViewChild } from '@microphi/flux';
import { combineLatest, map } from 'rxjs';
import { Mark, mark } from '../../pipes/pipes';
import { AppStore } from '../../store/app.store';
import { Message } from '../../store/state';
import style from './conversation.scss?inline';

interface Line {
  day: string | null;
  message: Message;
  mark: Mark;
}

/** The open conversation, the TUI's way: `14:05   bob │ text ●`. */
@Component({
  selector: 'o-conversation',
  style,
  template: html`
    <section class="o-panel" [class.focused]="focused">
      <span class="o-title">
        <span fx-if="open$">
          <button type="button" class="back" (click)="back()" aria-label="back to contacts">‹</button>
          {{ open$.contact | name }}
          <span fx-if="open$.contact.nickname" class="o-muted">· {{ open$.contact.address }}</span>
        </span>
        <span fx-else>Conversation</span>
      </span>

      <div class="scroller" #scroller role="log" aria-live="polite" aria-label="messages">
        <div fx-if="open$">
          <div fx-for="line of lines$; track line.message.id">
            <div fx-if="line.day" class="day" role="separator">─── {{ line.day }} ───</div>
            <div class="row" [class.out]="line.message.dir === 'out'">
              <span class="time o-muted">{{ line.message.sentAt | stamp }}</span>
              <span
                class="nick"
                [class.o-muted]="line.message.dir === 'out'"
                [class.o-accent]="line.message.dir === 'in'"
                >{{ line.message.dir === 'out' ? 'you' : (open$.contact | name) }}</span
              >
              <span class="sep" aria-hidden="true">│</span>
              <span class="body">
                <span class="text">{{ line.message.text }}</span>
                <span fx-if="line.message.delivery === 'failed' && line.message.reason" class="note o-error"
                  >✗ {{ line.message.reason }}</span
                >
                <span fx-if="details$" class="note o-muted">{{ line.mark.label }} · {{ line.message.at | stamp }}</span>
              </span>
              <span
                [className]="'mark ' + line.mark.role"
                [attr.aria-label]="line.mark.label"
                [title]="line.mark.label"
                >{{ line.mark.glyph }}</span
              >
            </div>
          </div>
          <p fx-if="!lines$?.length" class="o-muted hello">No messages yet. Say something.</p>
        </div>
        <div fx-else class="welcome">
          <p>No conversations yet.</p>
          <p>
            <button type="button" class="link" (click)="newConversation()"><span class="o-key">ctrl+n</span></button
            >&nbsp; start one with a wallet address
          </p>
          <p>
            <button type="button" class="link" (click)="copyMine()"><span class="o-key">ctrl+y</span></button
            >&nbsp; copy yours to share: <span class="o-muted">{{ me$ }}</span>
          </p>
        </div>
      </div>

      <div fx-if="conn$ === 'connecting' && error$" class="banner warn" role="status">✗ {{ error$ }}</div>
      <div fx-if="conn$ === 'connecting' && !error$" class="banner o-muted" role="status">
        ◌ connecting to the relay — messages wait here until it answers
      </div>
      <div fx-if="conn$ === 'reconnecting'" class="banner warn" role="status">
        ◌ lost the relay, reconnecting — new messages are queued and go out when it is back
      </div>

      <div class="composer fx-flex">
        <span class="prompt" aria-hidden="true">›</span>
        <label class="o-sr-only" for="composer">message</label>
        <textarea
          id="composer"
          #composer
          rows="1"
          [disabled]="!open$"
          [placeholder]="open$ ? 'message ' + (open$.contact | name) : 'ctrl+n to start a conversation'"
          [value]="draft"
          (input)="draft = $event.target.value"
          (keydown)="onKey($event)"
        ></textarea>
      </div>
    </section>
  `,
})
export class Conversation implements OnChanges<{ focused: boolean }>, OnViewInit, OnDestroy {
  private readonly store = injector(AppStore);
  @Input() focused = false;
  draft = '';
  @ViewChild('scroller') scroller?: HTMLElement;
  @ViewChild('composer') composer?: HTMLTextAreaElement;
  private follow?: MutationObserver;

  readonly open$ = combineLatest([
    this.store.select((s) => s.active),
    this.store.select((s) => s.conversations),
  ]).pipe(map(([active, conversations]) => (active ? conversations[active] ?? null : null)));

  readonly lines$ = this.open$.pipe(map((c) => (c ? withDays(c.messages) : [])));
  readonly details$ = this.store.select((s) => s.details);
  readonly conn$ = this.store.select((s) => s.conn);
  readonly error$ = this.store.select((s) => s.error);
  readonly me$ = this.store.select((s) => s.device?.address ?? '');

  fxOnViewInit(): void {
    // New lines scroll into view, as a terminal does.
    const scroller = this.scroller;
    if (!scroller) return;
    this.follow = new MutationObserver(() => (scroller.scrollTop = scroller.scrollHeight));
    this.follow.observe(scroller, { childList: true, subtree: true });
  }

  /** The composer takes the keyboard when the zone moves here, and gives it back. */
  fxOnChanges(changes: Partial<Changes<{ focused: boolean }>>): void {
    if (!changes.focused) return;
    if (changes.focused.newValue) this.composer?.focus();
    else this.composer?.blur();
  }

  fxOnDestroy(): void {
    this.follow?.disconnect();
  }

  onKey(event: KeyboardEvent): void {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      this.submit();
    }
  }

  submit(): void {
    const text = this.draft.trim();
    if (!text) return;
    this.store.dispatch('send', text);
    this.draft = '';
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
    const line = { day: day === last ? null : day, message, mark: mark(message.delivery) };
    last = day;
    return line;
  });
}
