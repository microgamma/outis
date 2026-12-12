import { Injectable } from '@microphi/di';
import { defer, from, map, Observable } from 'rxjs';
import { createPublicClient, hexToBytes, http, type Hex } from 'viem';
import { environment } from '../../environments/environment';
import { base58 } from './base58';

const PAGE = 100n;
const MOST_RELAYS = 3;

/** The parts of the Outis contract the web app reads. */
export const OUTIS_ABI = [
  {
    type: 'function',
    name: 'relayCount',
    inputs: [],
    outputs: [{ name: '', type: 'uint256' }],
    stateMutability: 'view',
  },
  {
    type: 'function',
    name: 'page',
    inputs: [
      { name: 'offset', type: 'uint256' },
      { name: 'limit', type: 'uint256' },
    ],
    outputs: [
      { name: 'ops', type: 'address[]' },
      {
        name: 'rs',
        type: 'tuple[]',
        components: [
          { name: 'peerId', type: 'bytes' },
          { name: 'addrs', type: 'string[]' },
          { name: 'price', type: 'uint256' },
          { name: 'active', type: 'bool' },
        ],
      },
    ],
    stateMutability: 'view',
  },
] as const;

export interface Listed {
  peerId: Hex;
  addrs: readonly string[];
  active: boolean;
}

/** `/tls/ws` (`/tls/sni/<host>/ws`) or the older `/wss`. */
const SECURE_WS = /\/(tls(\/sni\/[^/]+)?\/ws|wss)$/;

/**
 * The relays a browser can dial, from the registry: each active relay's
 * secure WebSocket addresses (all an https page may open), ending in its id.
 */
export function browserAddrs(listed: readonly Listed[]): string[] {
  return listed
    .filter((r) => r.active)
    .flatMap((r) => {
      const id = base58(hexToBytes(r.peerId));
      return r.addrs.filter((a) => SECURE_WS.test(a)).map((a) => `${a}/p2p/${id}`);
    })
    .slice(0, MOST_RELAYS);
}

@Injectable()
export class Registry {
  private readonly client = createPublicClient({ transport: http(environment.chainRpc) });

  /** Up to three relay addresses a browser can dial. */
  relays(): Observable<string[]> {
    return defer(() => from(this.read())).pipe(map(browserAddrs));
  }

  private async read(): Promise<Listed[]> {
    const address = environment.contract;
    const count = await this.client.readContract({ address, abi: OUTIS_ABI, functionName: 'relayCount' });
    const listed: Listed[] = [];
    for (let offset = 0n; offset < count; offset += PAGE) {
      const [, rs] = await this.client.readContract({
        address,
        abi: OUTIS_ABI,
        functionName: 'page',
        args: [offset, PAGE],
      });
      listed.push(...rs);
    }
    return listed;
  }
}
