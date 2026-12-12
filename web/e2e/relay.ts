import { spawn } from 'node:child_process';
import { appendFileSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

export const RELAY_FILE = join(tmpdir(), 'outis-e2e-relay.txt');

/**
 * Starts a relay on loopback with a WebSocket listener and writes the
 * address browsers dial (id included) to RELAY_FILE. Plain ws: the test page
 * is http, where a browser may open one. Returns the teardown.
 */
export default async function startRelay(): Promise<() => void> {
  const binary = resolve(import.meta.dirname, '../../target/debug/outis-relay');
  const data = mkdtempSync(join(tmpdir(), 'outis-e2e-'));
  const relay = spawn(
    binary,
    [
      '--listen', '/ip4/127.0.0.1/tcp/0',
      '--listen', '/ip4/127.0.0.1/tcp/0/ws',
      '--key-file', join(data, 'relay.key'),
      '--data-dir', join(data, 'data'),
    ],
    { stdio: ['ignore', 'pipe', 'inherit'] },
  );
  const addr = await new Promise<string>((done, fail) => {
    let out = '';
    relay.stdout.on('data', (chunk: Buffer) => {
      out += chunk.toString();
      appendFileSync(join(tmpdir(), 'outis-e2e-relay.log'), chunk);
      // Logs share stdout: the address is a line of its own.
      const line = out.split('\n').find((l) => l.startsWith('/') && l.includes('/ws/p2p/'));
      if (line) done(line.trim());
    });
    relay.on('exit', (code) => fail(new Error(`relay exited with ${code}`)));
    setTimeout(() => fail(new Error('relay printed no WebSocket address')), 20_000);
  });
  writeFileSync(RELAY_FILE, addr);
  return () => relay.kill();
}
