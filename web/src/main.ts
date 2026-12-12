import 'reflect-metadata';
import { App as FluxApp, bootstrap, registerGlobalStyles } from '@microphi/flux';
import { App } from './app/app';
import { Registry } from './app/chain/registry';
import { Contacts } from './app/components/contacts/contacts';
import { Conversation } from './app/components/conversation/conversation';
import { Footer } from './app/components/footer/footer';
import { Header } from './app/components/header/header';
import { Help } from './app/components/help/help';
import { Prompt } from './app/components/prompt/prompt';
import { Rain } from './app/components/rain/rain';
import { Engine } from './app/engine/engine';
import { Libp2pEngine } from './app/engine/libp2p-engine';
import { Chat } from './app/pages/chat/chat';
import { Onboarding } from './app/pages/onboarding/onboarding';
import { registerPipes } from './app/pipes/pipes';
import { History } from './app/storage/history';
import { AppStore } from './app/store/app.store';
import { Wallet } from './app/wallet/wallet';
import shared from './styles/shared.scss?url';

@FluxApp({
  declarations: [App, Chat, Onboarding, Header, Contacts, Conversation, Prompt, Footer, Help, Rain],
  providers: [AppStore, Registry, History, Wallet, { provide: Engine, useClass: Libp2pEngine }],
})
class Outis {}

registerPipes();
registerGlobalStyles(shared);
bootstrap(Outis);

// Mounted after bootstrap, so the providers exist when the root asks for them.
document.body.prepend(document.createElement('o-root'));

// What the Angular build's service worker left behind.
void globalThis.caches
  ?.keys()
  .then((names) => Promise.all(names.filter((name) => name.startsWith('ngsw:')).map((name) => caches.delete(name))));
