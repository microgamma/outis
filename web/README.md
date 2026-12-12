# outis web

The PWA: js-libp2p around the protocol core (Rust, in WebAssembly), a UI built with
[`@microphi/flux`](https://www.npmjs.com/package/@microphi/flux) web
components, state in [`@microphi/store`](https://www.npmjs.com/package/@microphi/store).

```bash
../scripts/build-wasm.sh   # the protocol core, into src/wasm (needs wasm-pack)
npm ci
npm start                  # http://localhost:4200
npm test                   # unit tests (vitest)
npm run build              # dist/, with the service worker
npm run e2e                # two browsers through a real relay; build it first:
                           # cargo build -p outis-relay
```
