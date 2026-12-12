# web: the outis PWA

TypeScript strict, built with Vite. The UI is `@microphi/flux` web components
(each its own shadow DOM), services come from `@microphi/di`, state lives in
`@microphi/store`.

## State

- `AppStore` is the single source of truth. Side effects (engine, wallet,
  registry, clipboard) are `@Effect`s; every state change is a pure `@Reduce`.
- Components hold `readonly x$ = this.store.select(...)` and the template reads
  `x$` as its latest value: no subscribe, no async pipe, no cleanup.
- **Inside an event handler an Observable property is still the Observable.**
  Never pass `x$` (or `x$.field`) from a template event: dispatch an action and
  let the store read its own state (see `answer`, `copy('link')`).
- Plain fields for purely local UI state (a text field's draft).
- The engine is `Engine`: `Libp2pEngine` runs js-libp2p (WebSockets to
  relays, WebRTC between browsers) around the protocol core, `outis-core` in
  WebAssembly (`src/wasm`, built by `scripts/build-wasm.sh`): everything that
  signs, seals or opens. Tests provide a fake through `TestBed.configure`.

## Components

- `injector(Service)` in field initializers; providers are listed in
  `src/main.ts`'s `@App`, and every component in its `declarations`.
- Templates: `fx-if` / `fx-else`, `fx-for="x of xs$; track x.id"`,
  `[prop]`, `[class.x]`, `[attr.x]`, `(event)`, `#ref` + `@ViewChild`.
  Pipes (`name`, `mark`, `stamp`, `short`) are registered in `pipes.ts`.
- Declare every field with an initializer (`x: T | undefined = undefined`):
  only owned properties re-render.
- Styles are encapsulated: a component's own SCSS is imported with
  `?inline` into `style`; `src/styles/shared.scss` (fx- utilities, `o-*`
  roles, `.o-panel`) is adopted into every shadow root; `document.scss` is
  the page (theme variables, which inherit into components).
- The build purges `shared.scss` down to the classes `src/**/*.ts` and
  `index.html` name (PurgeCSS in `vite.config.ts`; `o-*` is safelisted).
  Write fx- classes out in full: a class assembled at runtime gets purged.
- A panel's border and its `.o-title` must be in the same shadow root: put
  `<section class="o-panel">` inside the component, not on its host.

## Accessibility

- It MUST pass all AXE checks and WCAG AA: focus management, contrast, ARIA.

## Checks

`npm test` (vitest), `npm run build` (tsc + Vite + service worker),
`npm run e2e` (Playwright, two browsers through a real relay).
