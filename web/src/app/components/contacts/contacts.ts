import { injector } from '@microphi/di';
import { Component, html, Input } from '@microphi/flux';
import { combineLatest, map } from 'rxjs';
import { AppStore } from '../../store/app.store';
import style from './contacts.scss?inline';

/** The contacts list: most recent first, the open one marked ▌. */
@Component({
  selector: 'o-contacts',
  style,
  template: html`
    <section class="o-panel" [class.focused]="focused">
      <span class="o-title">Contacts</span>
      <div class="scroll">
        <ul fx-if="rows$?.length" role="listbox" aria-label="contacts" tabindex="-1">
          <li
            fx-for="row of rows$; track row.key"
            role="option"
            [attr.aria-selected]="row.active ? 'true' : 'false'"
            [class.active]="row.active"
            (click)="open(row.key)"
          >
            <span class="bar" aria-hidden="true">{{ row.active ? '▌' : ' ' }}</span>
            <span class="nick">{{ row.contact | name }}</span>
            <span fx-if="row.unread" class="unread" [attr.aria-label]="row.unread + ' unread'">{{ row.unread }}</span>
          </li>
        </ul>
        <p fx-else class="empty">
          no contacts yet<br />
          <span class="o-key">ctrl+n</span> <span class="o-muted">to add one</span>
        </p>
      </div>
    </section>
  `,
})
export class Contacts {
  private readonly store = injector(AppStore);
  @Input() focused = false;
  readonly rows$ = combineLatest([
    this.store.select((s) => s.order),
    this.store.select((s) => s.conversations),
    this.store.select((s) => s.active),
  ]).pipe(
    map(([order, conversations, active]) =>
      order
        .filter((k) => conversations[k])
        .map((k) => ({
          key: k,
          contact: conversations[k].contact,
          unread: conversations[k].unread,
          active: k === active,
        })),
    ),
  );

  open(key: string): void {
    this.store.dispatch('open', key);
  }
}
