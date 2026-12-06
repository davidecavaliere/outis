import { Injectable } from '@angular/core';
import { defer, from, map, Observable, switchMap } from 'rxjs';

interface Eip1193 {
  request(args: { method: string; params?: unknown[] }): Promise<unknown>;
}

/** An injected EIP-1193 wallet (MetaMask, Rabby, Frame…). */
@Injectable({ providedIn: 'root' })
export class Wallet {
  private get provider(): Eip1193 | undefined {
    return (globalThis as { ethereum?: Eip1193 }).ethereum;
  }

  get available(): boolean {
    return !!this.provider;
  }

  /** The account the wallet picks for this page. */
  account(): Observable<string> {
    return defer(() => from(this.need().request({ method: 'eth_requestAccounts' }))).pipe(
      map((accounts) => {
        const [first] = accounts as string[];
        if (!first) throw new Error('the wallet shared no account');
        return first;
      }),
    );
  }

  /** EIP-191 `personal_sign` of `message` by `address`. */
  sign(address: string, message: string): Observable<string> {
    return defer(() =>
      from(this.need().request({ method: 'personal_sign', params: [message, address] })),
    ).pipe(map((signature) => signature as string));
  }

  /** Picks the account and has it sign `messageFor(account)`. */
  signFor(messageFor: (account: string) => string): Observable<{ account: string; signature: string }> {
    return this.account().pipe(
      switchMap((account) =>
        this.sign(account, messageFor(account)).pipe(map((signature) => ({ account, signature }))),
      ),
    );
  }

  private need(): Eip1193 {
    const provider = this.provider;
    if (!provider) throw new Error('no wallet in this browser: paste a signature instead');
    return provider;
  }
}
