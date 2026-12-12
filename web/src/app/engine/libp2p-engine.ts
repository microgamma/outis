import { noise } from '@libp2p/noise';
import { yamux } from '@libp2p/yamux';
import { circuitRelayTransport } from '@libp2p/circuit-relay-v2';
import { privateKeyFromProtobuf } from '@libp2p/crypto/keys';
import { identify } from '@libp2p/identify';
import type { Connection, IdentifyResult, Libp2p, PeerId, Stream } from '@libp2p/interface';
import { peerIdFromString } from '@libp2p/peer-id';
import { ping } from '@libp2p/ping';
import { webRTC } from '@libp2p/webrtc';
import { webSockets } from '@libp2p/websockets';
import { Injectable } from '@microphi/di';
import { multiaddr, type Multiaddr } from '@multiformats/multiaddr';
import { createLibp2p } from 'libp2p';
import { defer, from, map, Observable, shareReplay } from 'rxjs';
import init, { Device, newMessageId, verifyAck } from '../../wasm/outis';
import wasmUrl from '../../wasm/outis_bg.wasm?url';
import { Engine } from './engine';
import { DeviceInfo, EngineEvent, Via } from './events';

/** Peer ↔ peer: one sealed letter per request. */
const DIRECT = '/outis/direct/0.2.0';
/** Peer → relay: directory and mailbox. */
const RELAY = '/outis/relay/0.3.0';
/** Relay → peer: mail held while this device was away. */
const PUSH = '/outis/push/0.1.0';

/** Wait before redialling a relay that dropped or refused us. */
const REDIAL_AFTER = 2_000;
/** Senders reach an online device directly; this only catches mail left
 * while a dial was failing. */
const MAILBOX_POLL = 30_000;
/** As long as rust-libp2p's request-response waits. */
const REQUEST_TIMEOUT = 10_000;
/** A browser-to-browser WebRTC connection gets this long before the letter
 * goes over the relay circuit instead. */
const WEBRTC_TIMEOUT = 5_000;
const MAX_MESSAGE = 10 * 1024 * 1024;
/** What a peer that can take a browser-to-browser WebRTC connection speaks. */
const WEBRTC_SIGNALLING = '/webrtc-signaling/0.0.1';

type Body =
  | { text: string }
  | { receipt: { of: string; kind: 'delivered' | 'read' } }
  | { copy: { to: string; text: string } };

/** A letter to send: a message to every device of an address, or a receipt
 * or copy (silent: nobody waits on their outcome). */
interface Outbound {
  id: string;
  to: string;
  body: Body;
  /** Only this device: receipts. */
  only?: string;
}

/** A letter `Device.open` authenticated. */
interface Opened {
  from: string;
  device: string;
  id: string;
  sentAt: number;
  body: Body;
}

/** A letter sealed for one device, with the relays its record names. */
interface Sealed {
  device: string;
  envelope: unknown;
  relays: string[];
}

interface Mail {
  id: string;
  envelope: unknown;
}

/** A relay's answer, as rust-libp2p's JSON codec writes the enum. */
type RelayResponse = 'Ok' | { Records: unknown[] } | { Mail: Mail[] } | { Error: string };

/** One of this device's relays. */
interface Link {
  addr: Multiaddr;
  id: PeerId;
  /** Reserved on: reachable through it, and relay requests may go to it. */
  reserved: boolean;
  /** One fetch per relay at a time, and none until the previous batch is
   * acked: two in flight would both return the same mail. */
  fetching: boolean;
  redial?: ReturnType<typeof setTimeout>;
}

const now = (): number => Math.floor(Date.now() / 1000);
const isSilent = (out: Outbound): boolean => !('text' in out.body);
const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** Reads a stream to its end (the remote closed its writing side) as JSON. */
async function readJson<T>(stream: Stream): Promise<T> {
  const chunks: Uint8Array[] = [];
  let size = 0;
  for await (const chunk of stream) {
    const bytes = chunk instanceof Uint8Array ? chunk : chunk.subarray();
    size += bytes.length;
    if (size > MAX_MESSAGE) throw new Error('message too large');
    chunks.push(bytes);
  }
  const all = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    all.set(chunk, offset);
    offset += chunk.length;
  }
  return JSON.parse(decoder.decode(all)) as T;
}

/** Writes `value` as JSON and closes the writing side: rust-libp2p's
 * request-response JSON codec. */
async function writeJson(stream: Stream, value: unknown): Promise<void> {
  if (!stream.send(encoder.encode(JSON.stringify(value)))) await stream.onDrain();
  await stream.close();
}

/** Fails `work` after `ms`, resetting `stream` with it. */
async function within<T>(ms: number, stream: Stream, work: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, fail) => {
    timer = setTimeout(() => {
      const error = new Error('timed out');
      stream.abort(error);
      fail(error);
    }, ms);
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

/** The relay a circuit address of ours goes through, `…/p2p/<relay>/p2p-circuit`. */
function circuitRelay(addr: Multiaddr): string | undefined {
  const parts = addr.toString().split('/');
  const circuit = parts.lastIndexOf('p2p-circuit');
  return circuit >= 2 && parts[circuit - 2] === 'p2p' ? parts[circuit - 1] : undefined;
}

/**
 * The networking: js-libp2p, with WebSockets to relays (wss from an https
 * page) and WebRTC between browsers (signalled over a relay circuit),
 * falling back to the circuit itself for peers that cannot do WebRTC.
 * Everything that signs, seals or opens is `Device`, Rust in WebAssembly.
 */
class Session {
  private readonly links: Link[];
  private reachable = false;
  private queued: Outbound[] = [];
  private poll?: ReturnType<typeof setInterval>;
  private stopped = false;

  constructor(
    private readonly node: Libp2p,
    private readonly device: Device,
    private readonly me: string,
    relays: Multiaddr[],
    private readonly emit: (event: EngineEvent) => void,
  ) {
    this.links = relays.map((addr) => {
      const id = addr.getComponents().findLast((c) => c.name === 'p2p')?.value;
      if (!id) throw new Error(`relay address without /p2p/<id>: ${addr}`);
      return { addr, id: peerIdFromString(id), reserved: false, fetching: false };
    });
  }

  async start(): Promise<void> {
    const handlers = { runOnLimitedConnection: true };
    await this.node.handle(DIRECT, (stream, connection) => this.onDirect(stream, connection), handlers);
    await this.node.handle(PUSH, (stream) => this.onPush(stream), handlers);
    this.node.addEventListener('self:peer:update', () => this.onAddresses());
    this.node.addEventListener('peer:disconnect', ({ detail }) => {
      const link = this.linkOf(detail);
      if (link) this.lost(link);
    });
    this.poll = setInterval(() => this.links.forEach((l) => this.fetch(l)), MAILBOX_POLL);
    this.links.forEach((l) => this.dial(l));
  }

  async stop(): Promise<void> {
    this.stopped = true;
    clearInterval(this.poll);
    this.links.forEach((l) => clearTimeout(l.redial));
    await this.node.stop();
  }

  send(out: Outbound): void {
    const relay = this.directory();
    if (!relay) {
      this.queued.push(out);
      return;
    }
    // A message to someone else is also copied to this wallet's other
    // devices. (To our own address the fan-out already reaches them.)
    if ('text' in out.body && out.to.toLowerCase() !== this.me.toLowerCase()) {
      const copy: Outbound = { id: out.id, to: this.me, body: { copy: { to: out.to, text: out.body.text } } };
      void this.lookup(relay, copy);
    }
    void this.lookup(relay, out);
  }

  // ---- relays ------------------------------------------------------------

  private linkOf(peer: PeerId): Link | undefined {
    return this.links.find((l) => l.id.equals(peer));
  }

  /** The relay to ask directory questions: the first one reserved on.
   * Relays share records, so any of them answers for all. */
  private directory(): PeerId | undefined {
    return this.links.find((l) => l.reserved)?.id;
  }

  private dial(link: Link): void {
    link.redial = undefined;
    this.node.dial(link.addr).catch((error: unknown) => {
      console.warn('cannot reach relay', link.addr.toString(), error);
      this.scheduleRedial(link);
    });
  }

  private scheduleRedial(link: Link): void {
    if (!this.stopped && !link.redial) link.redial = setTimeout(() => this.dial(link), REDIAL_AFTER);
  }

  /** A relay is gone: stop using it until it is back. Offline only once
   * every relay is. */
  private lost(link: Link): void {
    link.reserved = false;
    link.fetching = false;
    this.scheduleRedial(link);
    if (this.reachable && !this.directory()) {
      this.reachable = false;
      this.emit({ type: 'offline' });
    }
  }

  /** Our addresses changed: a reservation was made or lost. Circuit
   * addresses name the relay that holds them. */
  private onAddresses(): void {
    const reserved = new Set(this.node.getMultiaddrs().map(circuitRelay).filter(Boolean));
    for (const link of this.links) {
      const now = reserved.has(link.id.toString());
      if (now && !link.reserved) this.onReserved(link);
      else if (!now && link.reserved) link.reserved = false;
    }
  }

  /** Reserved on a relay: publish where we receive, drain whatever arrived
   * there while we were away, then send what was queued. */
  private onReserved(link: Link): void {
    link.reserved = true;
    this.publish();
    this.fetch(link);
    const queued = this.queued;
    this.queued = [];
    queued.forEach((out) => this.send(out));
  }

  private async request(relay: PeerId, request: unknown): Promise<RelayResponse> {
    const stream = await this.node.dialProtocol(relay, RELAY, { signal: AbortSignal.timeout(REQUEST_TIMEOUT) });
    return within(REQUEST_TIMEOUT, stream, writeJson(stream, request).then(() => readJson<RelayResponse>(stream)));
  }

  /** Where this device receives, published to every relay it is reserved
   * on: relays pass records on to each other, but not every relay this
   * device uses has to be in the same network. */
  private publish(): void {
    const record = JSON.parse(this.device.record(this.links.map((l) => l.addr.toString())));
    for (const link of this.links.filter((l) => l.reserved)) {
      this.request(link.id, { Publish: record })
        .then((response) => {
          if (response !== 'Ok') return console.warn('relay refused the record', response);
          if (!this.reachable) {
            this.reachable = true;
            this.emit({ type: 'reachable' });
          }
        })
        .catch((error: unknown) => console.warn('cannot publish the record', error));
    }
  }

  private fetch(link: Link): void {
    if (!link.reserved || link.fetching) return;
    link.fetching = true;
    this.request(link.id, 'Fetch')
      .then(async (response) => {
        if (typeof response !== 'object' || !('Mail' in response) || !response.Mail.length) return;
        // Still "fetching" until the ack lands, so the next poll cannot
        // return this batch again.
        await this.request(link.id, { Ack: this.readMail(response.Mail) });
      })
      .catch((error: unknown) => console.warn('cannot fetch mail', error))
      .finally(() => (link.fetching = false));
  }

  // ---- sending -----------------------------------------------------------

  private async lookup(relay: PeerId, out: Outbound): Promise<void> {
    try {
      const response = await this.request(relay, { Lookup: out.to });
      if (typeof response !== 'object' || !('Records' in response)) {
        throw new Error('Error' in (response as object) ? (response as { Error: string }).Error : 'no records');
      }
      this.deliver(out, response.Records);
    } catch (error) {
      if (isSilent(out)) return;
      this.emit({ type: 'undeliverable', id: out.id, to: out.to, device: '', reason: String(error), at: now() });
    }
  }

  /** Seals the letter to every device of its address except this one (or
   * its one device, for a receipt) and sends each copy. */
  private deliver(out: Outbound, records: unknown[]): void {
    const sealed: Sealed[] = JSON.parse(
      this.device.seal(JSON.stringify(records), out.to, out.id, JSON.stringify(out.body), out.only),
    );
    if (!sealed.length && !isSilent(out)) {
      this.emit({ type: 'noDevices', id: out.id, to: out.to, at: now() });
    }
    sealed.forEach((s) => void this.direct(out, s));
  }

  /** Directly to the device; if it cannot be reached, left on our own relay,
   * which pushes it to the device when it next comes online. */
  private async direct(out: Outbound, sealed: Sealed): Promise<void> {
    try {
      const stream = await this.openDirect(sealed);
      const ack = await within(
        REQUEST_TIMEOUT,
        stream,
        writeJson(stream, { envelope: sealed.envelope }).then(() => readJson<unknown>(stream)),
      );
      const by = verifyAck(JSON.stringify(ack), sealed.device);
      if (by.toLowerCase() !== out.to.toLowerCase()) throw new Error(`acked by a device of ${by}`);
      if (!isSilent(out)) this.sent(out, sealed.device, 'direct');
    } catch (error) {
      console.info('not reachable directly: leaving it on our relay', sealed.device, error);
      await this.deposit(out, sealed);
    }
  }

  /** A stream to the device: over a connection already open, else a direct
   * WebRTC connection signalled through its relays, else their circuit. */
  private async openDirect(sealed: Sealed): Promise<Stream> {
    const peer = peerIdFromString(sealed.device);
    const options = { runOnLimitedConnection: true };
    if (this.node.getConnections(peer).some((c) => !c.limits)) {
      return this.node.dialProtocol(peer, DIRECT, options);
    }
    const through = (suffix: string): Multiaddr[] =>
      sealed.relays.map((r) => multiaddr(`${r}/p2p-circuit${suffix}/p2p/${sealed.device}`));
    // The circuit first: what the device speaks decides the rest. Trying
    // WebRTC blind fails on a peer without it (the TUI), and the circuit it
    // opened for signalling is then closed under the fallback's stream.
    const identified = this.identified(peer);
    const circuit = await this.node.dial(through(''), { signal: AbortSignal.timeout(REQUEST_TIMEOUT) });
    if ((await identified).includes(WEBRTC_SIGNALLING)) {
      try {
        return await this.node.dialProtocol(through('/webrtc'), DIRECT, {
          ...options,
          signal: AbortSignal.timeout(WEBRTC_TIMEOUT),
        });
      } catch (error) {
        console.info('no WebRTC to the device, staying on the circuit', sealed.device, error);
      }
    }
    return circuit.newStream(DIRECT, options);
  }

  /** The protocols `peer` speaks: known already, or from the identify that
   * libp2p runs on every new connection (a second one alongside it is
   * refused). Nothing, if it does not come in time. Call before dialling. */
  private identified(peer: PeerId): Promise<string[]> {
    return new Promise((resolve) => {
      const done = (protocols: string[]): void => {
        clearTimeout(timer);
        this.node.removeEventListener('peer:identify', onIdentify);
        resolve(protocols);
      };
      const onIdentify = ({ detail }: CustomEvent<IdentifyResult>): void => {
        if (detail.peerId.equals(peer)) done(detail.protocols);
      };
      const timer = setTimeout(() => done([]), REQUEST_TIMEOUT);
      this.node.addEventListener('peer:identify', onIdentify);
      void this.node.peerStore
        .get(peer)
        .then((known) => known.protocols.length && done(known.protocols))
        .catch(() => undefined);
    });
  }

  /** Leaves the envelope on the first of our relays that takes it; the last
   * refusal is what the sender is told. */
  private async deposit(out: Outbound, sealed: Sealed): Promise<void> {
    let reason = 'unreachable, and none of our relays is up';
    for (const link of this.links.filter((l) => l.reserved)) {
      try {
        const response = await this.request(link.id, { Deposit: { to: sealed.device, envelope: sealed.envelope } });
        if (response === 'Ok') {
          if (!isSilent(out)) this.sent(out, sealed.device, 'mailbox');
          return;
        }
        reason = typeof response === 'object' && 'Error' in response ? response.Error : 'unexpected answer';
      } catch (error) {
        reason = String(error);
      }
    }
    if (!isSilent(out)) {
      this.emit({ type: 'undeliverable', id: out.id, to: out.to, device: sealed.device, reason, at: now() });
    }
  }

  private sent(out: Outbound, device: string, via: Via): void {
    this.emit({ type: 'sent', id: out.id, to: out.to, device, via, at: now() });
  }

  // ---- receiving ---------------------------------------------------------

  /** A letter straight from its sender, who must be who Noise authenticated. */
  private async onDirect(stream: Stream, connection: Connection): Promise<void> {
    try {
      const request = await within(REQUEST_TIMEOUT, stream, readJson<{ envelope: unknown }>(stream));
      const opened: Opened = JSON.parse(this.device.open(JSON.stringify(request.envelope)));
      if (opened.device !== connection.remotePeer.toString()) {
        throw new Error(`letter signed by ${opened.device}, sent by ${connection.remotePeer}`);
      }
      await writeJson(stream, JSON.parse(this.device.ack()));
      this.onLetter(opened, 'direct');
    } catch (error) {
      // Resetting fails the sender's request: it falls back to the mailbox.
      console.warn('rejected letter', error);
      stream.abort(error instanceof Error ? error : new Error(String(error)));
    }
  }

  /** Mail a relay held for us. Anyone may push: every letter is sealed,
   * signed and ratcheted, so a forged or replayed one is dropped. */
  private async onPush(stream: Stream): Promise<void> {
    try {
      const push = await within(REQUEST_TIMEOUT, stream, readJson<{ mail: Mail[] }>(stream));
      await writeJson(stream, { ids: this.readMail(push.mail) });
    } catch (error) {
      console.warn('push failed', error);
      stream.abort(error instanceof Error ? error : new Error(String(error)));
    }
  }

  /** Reads held mail; returns the ids to ack. Unreadable mail is acked too,
   * or it would come back forever. */
  private readMail(mail: Mail[]): string[] {
    for (const { id, envelope } of mail) {
      try {
        this.onLetter(JSON.parse(this.device.open(JSON.stringify(envelope))), 'mailbox');
      } catch (error) {
        console.warn('discarding unreadable mail', id, error);
      }
    }
    return mail.map((m) => m.id);
  }

  /** A message to show, a receipt about one we sent, or a copy of one this
   * wallet sent from another device. A message that waited in the mailbox
   * is answered with a delivered receipt: its sender only knows the relay
   * took it. */
  private onLetter(letter: Opened, via: Via): void {
    const { from, device, id, sentAt, body } = letter;
    if ('text' in body) {
      if (via === 'mailbox') this.send(receipt(from, device, id, 'delivered'));
      this.emit({ type: 'received', id, from, device, text: body.text, sentAt, receivedAt: now(), via });
    } else if ('receipt' in body) {
      this.emit({ type: 'receipt', id: body.receipt.of, from, device, kind: body.receipt.kind, at: now() });
    } else {
      const { to, text } = body.copy;
      this.emit({ type: 'sentElsewhere', id, to, device, text, sentAt, receivedAt: now() });
    }
  }
}

function receipt(to: string, device: string, of: string, kind: 'delivered' | 'read'): Outbound {
  return { id: newMessageId(), to, body: { receipt: { of, kind } }, only: device };
}

/** The engine: the protocol core loaded once (Vite names the file by its
 * hash), the network started on demand. */
@Injectable()
export class Libp2pEngine extends Engine {
  private readonly ready$ = defer(() => from(init({ module_or_path: wasmUrl }))).pipe(shareReplay(1));
  private device?: Device;
  private session?: Session;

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
      let session: Session | undefined;
      let closed = false;
      const run = async (): Promise<void> => {
        const device = this.opened();
        device.ready();
        const me = device.address;
        if (!me) throw new Error('link the device to a wallet first');
        if (!relays.length) throw new Error('no relay configured');
        const node = await createLibp2p({
          privateKey: privateKeyFromProtobuf(device.privateKey()),
          addresses: {
            // A reservation on each relay, and WebRTC from other browsers.
            listen: [...relays.map(() => '/p2p-circuit'), '/webrtc'],
          },
          transports: [webSockets(), webRTC(), circuitRelayTransport()],
          connectionEncrypters: [noise()],
          streamMuxers: [yamux()],
          // Relays may sit on a private network (or loopback, in the tests).
          connectionGater: { denyDialMultiaddr: () => false },
          services: { identify: identify(), ping: ping() },
        });
        session = new Session(node, device, me, relays.map((r) => multiaddr(r)), (e) => subscriber.next(e));
        if (closed) return void node.stop();
        this.session = session;
        await session.start();
      };
      run().catch((error: unknown) => subscriber.error(error));
      return () => {
        closed = true;
        if (this.session === session) this.session = undefined;
        void session?.stop();
      };
    });
  }

  send(to: string, text: string): string {
    const id = newMessageId();
    this.running().send({ id, to, body: { text } });
    return id;
  }

  markRead(from: string, device: string, id: string): void {
    this.running().send(receipt(from, device, id, 'read'));
  }

  private opened(): Device {
    if (!this.device) throw new Error('the device is not open yet');
    return this.device;
  }

  private running(): Session {
    if (!this.session) throw new Error('the engine is not running');
    return this.session;
  }
}
