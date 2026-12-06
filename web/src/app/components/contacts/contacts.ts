import { AsyncPipe } from '@angular/common';
import { Component, inject, input } from '@angular/core';
import { combineLatest, map } from 'rxjs';
import { NamePipe } from '../../pipes/pipes';
import { AppStore } from '../../store/app.store';

/** The contacts list: most recent first, the open one marked ▌. */
@Component({
  selector: 'o-contacts',
  imports: [AsyncPipe, NamePipe],
  template: `
    <span class="o-title">Contacts</span>
    <div class="scroll">
    @if (rows$ | async; as rows) {
      @if (rows.length) {
        <ul role="listbox" aria-label="contacts" tabindex="-1">
          @for (row of rows; track row.key) {
            <li
              role="option"
              [attr.aria-selected]="row.active"
              [class.active]="row.active"
              (click)="open(row.key)"
            >
              <span class="bar" aria-hidden="true">{{ row.active ? '▌' : ' ' }}</span>
              <span class="nick">{{ row.contact | name }}</span>
              @if (row.unread) {
                <span class="unread" [attr.aria-label]="row.unread + ' unread'">{{ row.unread }}</span>
              }
            </li>
          }
        </ul>
      } @else {
        <p class="empty">
          no contacts yet<br />
          <span class="o-key">ctrl+n</span> <span class="o-muted">to add one</span>
        </p>
      }
    }
    </div>
  `,
  styleUrl: './contacts.scss',
  host: { class: 'o-panel', '[class.focused]': 'focused()' },
})
export class Contacts {
  private readonly store = inject(AppStore);
  readonly focused = input(false);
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
