import { expect, test } from '@playwright/test';
import { KEYS, linkAndConnect, person } from './fixtures';

test('two browsers link their wallets and talk through a relay over WebRTC', async ({ browser }) => {
  const alice = await person(browser, KEYS.alice);
  const bob = await person(browser, KEYS.bob);

  // Onboarding, then online: the header shows the linked address.
  for (const p of [alice, bob]) {
    await expect(p.page.getByRole('heading', { name: /outis/ })).toBeVisible();
    await linkAndConnect(p.page);
    await expect(p.page.getByRole('button', { name: p.address })).toBeVisible();
  }

  // Alice opens a conversation with Bob from the keyboard, as in the TUI.
  await alice.page.keyboard.press('Alt+n');
  await alice.page.getByLabel(/new conversation/).fill(`${bob.address} bob`);
  await alice.page.keyboard.press('Enter');
  await expect(alice.page.locator('.o-title').filter({ hasText: 'bob' })).toBeVisible();

  await alice.page.getByLabel('message', { exact: true }).fill('hello nobody');
  await alice.page.keyboard.press('Enter');

  // Alice sees it reach Bob's device, directly through the relay's circuit.
  const mark = alice.page.locator('.row .mark').last();
  await expect(mark).toHaveText('●');

  // Bob has it from a stranger, now a contact with one unread; he opens it.
  const contact = bob.page.getByRole('option');
  await expect(contact).toHaveCount(1);
  await expect(contact).toContainText('1');
  await contact.click();
  await expect(bob.page.getByRole('log')).toContainText('hello nobody');

  // Opened is read: the receipt reaches Alice.
  await expect(mark).toHaveText('◉');

  // And Bob answers.
  await bob.page.getByLabel('message', { exact: true }).fill('who is there?');
  await bob.page.keyboard.press('Enter');
  await expect(alice.page.getByRole('log')).toContainText('who is there?');
  if (process.env['E2E_SHOTS']) {
    await alice.page.screenshot({ path: 'test-results/alice.png' });
    await bob.page.setViewportSize({ width: 390, height: 760 });
    await bob.page.screenshot({ path: 'test-results/bob-phone.png' });
  }
});

test('the help overlay lists the keys and the delivery marks', async ({ browser }) => {
  const alice = await person(browser, KEYS.alice);
  await linkAndConnect(alice.page);
  await alice.page.keyboard.press('F1');
  const help = alice.page.getByRole('dialog', { name: 'Keys' });
  await expect(help).toContainText('in their mailbox on the relay');
  await alice.page.keyboard.press('Escape');
  await expect(help).toBeHidden();
});
