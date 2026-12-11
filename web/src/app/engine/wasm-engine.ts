import { Injectable } from '@microphi/di';
import { defer, from, map, Observable, shareReplay } from 'rxjs';
import init, { Device, Peer } from '../../wasm/outis';
import wasmUrl from '../../wasm/outis_bg.wasm?url';
import { Engine } from './engine';
import { DeviceInfo, EngineEvent } from './events';

/** The Rust engine, loaded once; Vite names the file by its hash. */
@Injectable()
export class WasmEngine extends Engine {
  private readonly ready$ = defer(() => from(init({ module_or_path: wasmUrl }))).pipe(
    shareReplay(1),
  );
  private device?: Device;
  private peer?: Peer;

  open(profile: string): Observable<DeviceInfo> {
    return this.ready$.pipe(
      map(() => {
        this.device ??= new Device(profile);
        return { peerId: this.device.peerId, address: this.device.address ?? null };
      }),
    );
  }

  linkMessage(address: string): string {
    return this.opened().linkMessage(address);
  }

  link(signature: string): string {
    return this.opened().link(signature);
  }

  start(relays: string[]): Observable<EngineEvent> {
    return new Observable<EngineEvent>((subscriber) => {
      try {
        this.peer = this.opened().start(relays, (event: EngineEvent) => subscriber.next(event));
      } catch (error) {
        subscriber.error(error);
      }
      return () => {
        this.peer?.shutdown();
        this.peer = undefined;
      };
    });
  }

  send(to: string, text: string): string {
    return this.running().send(to, text);
  }

  markRead(from: string, device: string, id: string): void {
    this.running().markRead(from, device, id);
  }

  private opened(): Device {
    if (!this.device) throw new Error('the device is not open yet');
    return this.device;
  }

  private running(): Peer {
    if (!this.peer) throw new Error('the engine is not running');
    return this.peer;
  }
}
