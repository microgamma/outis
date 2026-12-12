import { Browser, Page, expect } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { privateKeyToAccount } from 'viem/accounts';
import { RELAY_FILE } from './relay';

/** Anvil's well-known test keys: never real money. */
export const KEYS = {
  alice: '0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a',
  bob: '0x7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6',
} as const;

export function relayAddr(): string {
  return readFileSync(RELAY_FILE, 'utf8').trim();
}

/**
 * A browser with an injected wallet that signs with `key`: the page sees
 * `window.ethereum`, the signing happens here, in the test process.
 */
export async function person(browser: Browser, key: `0x${string}`): Promise<{ page: Page; address: string }> {
  const account = privateKeyToAccount(key);
  const context = await browser.newContext({ permissions: ['clipboard-read', 'clipboard-write'] });
  await context.exposeBinding('__outisSign', (_source, message: string) => account.signMessage({ message }));
  await context.addInitScript((address: string) => {
    (window as unknown as { ethereum: unknown }).ethereum = {
      request: async ({ method, params }: { method: string; params?: unknown[] }) => {
        if (method === 'eth_requestAccounts') return [address];
        if (method === 'personal_sign') {
          return (window as unknown as { __outisSign(m: string): Promise<string> }).__outisSign(
            params![0] as string,
          );
        }
        throw new Error(`unsupported ${method}`);
      },
    };
  }, account.address);
  const page = await context.newPage();
  if (process.env['E2E_CONSOLE']) page.on('console', (m) => console.log(`[${key.slice(2, 6)}] ${m.text()}`));
  // js-libp2p's own log, into the console above: E2E_CONSOLE=1 E2E_DEBUG='libp2p:*'.
  const debug = process.env['E2E_DEBUG'];
  if (debug) await page.addInitScript((d) => localStorage.setItem('debug', d), debug);
  await page.goto(`/?relay=${encodeURIComponent(relayAddr())}`);
  return { page, address: account.address };
}

/** Links the device with the injected wallet and waits to be online. */
export async function linkAndConnect(page: Page): Promise<void> {
  if (process.env['E2E_SHOTS']) {
    await expect(page.getByRole('button', { name: /link with my wallet/ })).toBeVisible();
    await page.waitForTimeout(800);
    await page.screenshot({ path: 'test-results/onboarding.png' });
  }
  await page.getByRole('button', { name: /link with my wallet/ }).click();
  await expect(page.getByRole('status').filter({ hasText: 'online' })).toBeVisible();
}
