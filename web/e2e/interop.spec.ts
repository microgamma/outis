import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { expect, test } from '@playwright/test';
import { KEYS, linkAndConnect, person, relayAddr } from './fixtures';

/** Anvil's fifth account: the bot's wallet (alice and bob are the third and fourth). */
const BOT_KEY = '0x47e179ec197488593b187f80a00eb0da91f1b9d0b13f8733639f19c30a34926a';
const BOT_ADDRESS = '0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65';

let bot: ChildProcess | undefined;

/** The TUI's engine (`target/debug/outis-bot`, rust-libp2p): it echoes
 * every message back and reads it at once. Online once it says so. */
async function startBot(): Promise<void> {
  const binary = resolve(import.meta.dirname, '../../target/debug/outis-bot');
  bot = spawn(binary, ['--relay', relayAddr(), '--wallet-key', BOT_KEY], {
    env: { ...process.env, XDG_DATA_HOME: mkdtempSync(join(tmpdir(), 'outis-e2e-bot-')) },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  await new Promise<void>((done, fail) => {
    bot!.stdout!.on('data', (chunk: Buffer) => {
      if (process.env['E2E_CONSOLE']) process.stdout.write(`[bot] ${chunk}`);
      if (chunk.toString().includes('reachable')) done();
    });
    bot!.on('exit', (code) => fail(new Error(`bot exited with ${code}`)));
    setTimeout(() => fail(new Error('bot never became reachable')), 20_000);
  });
}

test.afterEach(() => bot?.kill());

test('a browser and a Rust peer talk through the relay circuit', async ({ browser }) => {
  await startBot();
  const alice = await person(browser, KEYS.alice);
  await linkAndConnect(alice.page);

  await alice.page.keyboard.press('Alt+n');
  await alice.page.getByLabel(/new conversation/).fill(`${BOT_ADDRESS} bot`);
  await alice.page.keyboard.press('Enter');
  await alice.page.getByLabel('message', { exact: true }).fill('ping from js-libp2p');
  await alice.page.keyboard.press('Enter');

  // Delivered and read by the bot, whose echo comes back the other way.
  await expect(alice.page.locator('.row.out .mark').first()).toHaveText('◉');
  await expect(alice.page.getByRole('log')).toContainText('echo: ping from js-libp2p');
});
