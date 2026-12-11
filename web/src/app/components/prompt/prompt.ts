import { injector } from '@microphi/di';
import { Component, css, html, OnViewInit, ViewChild } from '@microphi/flux';
import { AppStore } from '../../store/app.store';

/** The one-line prompt over the composer: a new conversation, or a rename. */
@Component({
  selector: 'o-prompt',
  style: css`
    :host {
      display: block;
      padding: 0 1ch;
      border-top: 1px solid var(--o-focus);
      background: var(--o-surface);
    }
    input {
      flex: 1;
      background: transparent;
      border: 0;
      outline: none;
      caret-color: var(--o-success);
    }
  `,
  template: html`
    <form class="fx-flex fx-gap-2" (submit)="$event.preventDefault(); submit()">
      <label class="o-accent" for="prompt">{{
        kind$ === 'new' ? 'new conversation — address, then a nickname:' : 'nickname:'
      }}</label>
      <input
        id="prompt"
        #field
        autocomplete="off"
        spellcheck="false"
        [value]="value"
        (input)="value = $event.target.value"
        [placeholder]="kind$ === 'new' ? '0x… bob' : 'empty to forget the nickname'"
      />
      <span class="o-muted"><span class="o-key">esc</span> cancel</span>
    </form>
  `,
})
export class Prompt implements OnViewInit {
  private readonly store = injector(AppStore);
  readonly kind$ = this.store.select((s) => s.prompt);
  value = '';
  @ViewChild('field') field?: HTMLInputElement;

  fxOnViewInit(): void {
    this.field?.focus();
  }

  submit(): void {
    this.store.dispatch('answer', this.value);
  }
}
