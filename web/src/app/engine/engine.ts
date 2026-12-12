import { Injectable } from '@microphi/di';
import { Observable } from 'rxjs';
import { DeviceInfo, EngineEvent } from './events';

/**
 * The peer engine as the app sees it. The real one is js-libp2p around the
 * protocol core in WebAssembly (`Libp2pEngine`); tests provide a fake.
 */
@Injectable()
export abstract class Engine {
  /** Opens (or makes) this browser's device for `profile`. */
  abstract open(profile: string): Observable<DeviceInfo>;
  /** The message the wallet at `address` signs to link the device. */
  abstract linkMessage(address: string): string;
  /** Completes the link with the wallet's signature; returns the address. */
  abstract link(signature: string): string;
  /** Runs the engine on `relays`; completes never, errors if it cannot start. */
  abstract start(relays: string[]): Observable<EngineEvent>;
  /** Queues `text` to every device of `to`; returns the message id. */
  abstract send(to: string, text: string): string;
  abstract markRead(from: string, device: string, id: string): void;
}
