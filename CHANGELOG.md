# Changelog

All notable changes to this project are documented here, generated from
[Conventional Commits](https://conventionalcommits.org) by git-cliff.

## [0.8.0](https://github.com/microgamma/outis/compare/v0.7.0...v0.8.0) (2026-12-12)

### 🚀 Features

- **web:** Js-libp2p networking around the Rust protocol core ([8ce2623](https://github.com/microgamma/outis/commit/8ce2623ea68b89c8588ab4b35649d8a8a694d9fe))

## [0.7.0](https://github.com/microgamma/outis/compare/v0.6.2...v0.7.0) (2026-12-11)

### 🚀 Features

- **web:** The PWA on @microphi/flux, built with Vite (#15) ([85af9a2](https://github.com/microgamma/outis/commit/85af9a20b6f0eebd7d6d6708e24d90546f85bf0d))

### 🐛 Fixes

- **web:** Publish the service worker (#13) ([0eb5545](https://github.com/microgamma/outis/commit/0eb5545f555021764337b510d50ef598c69b9003))

### 📝 Documentation

- The repo lives under microgamma, the web app at outis.microgamma.io (#12) ([2abeeb0](https://github.com/microgamma/outis/commit/2abeeb041e9c0aa3520c802297bc0c0849550981))

## [0.6.2](https://github.com/microgamma/outis/compare/v0.6.1...v0.6.2) (2026-12-08)

### 🐛 Fixes

- **relay:** The public relay moves to ports 4101-4103 (#11) ([42a0609](https://github.com/microgamma/outis/commit/42a0609afa2d3f0e637c09fc3fd724b21362e333))

## [0.6.1](https://github.com/microgamma/outis/compare/v0.6.0...v0.6.1) (2026-12-07)

### 🐛 Fixes

- **tui:** The public relay moved to 92.5.133.36 ([0784005](https://github.com/microgamma/outis/commit/07840059fbcbef11f345540377ad94678923defc))

## [0.6.0](https://github.com/microgamma/outis/compare/v0.5.2...v0.6.0) (2026-12-07)

### 🚀 Features

- **relay:** Run a relay at home, behind a router (#5) ([d0fe548](https://github.com/microgamma/outis/commit/d0fe5488a583627f8b69261c9d3d3b19598b166b))

## [0.5.2](https://github.com/microgamma/outis/compare/v0.5.1...v0.5.2) (2026-12-07)

### 🐛 Fixes

- **chain:** A reshuffled listing costs no transaction (#8) ([8ef99c2](https://github.com/microgamma/outis/commit/8ef99c2f3e22ad4e1eda5238de59aaff69f7ca83))

## [0.5.1](https://github.com/microgamma/outis/compare/v0.5.0...v0.5.1) (2026-12-06)

### 🐛 Fixes

- Browsers find the public relay (#7) ([2af98c4](https://github.com/microgamma/outis/commit/2af98c4b4f2c2daa07e0f98c3d670a4fabf365f7))

## [0.5.0](https://github.com/microgamma/outis/compare/v0.4.0...v0.5.0) (2026-12-06)

### 🚀 Features

- **web:** The Outis PWA, with the engine in WebAssembly (#6) ([d97446b](https://github.com/microgamma/outis/commit/d97446baf0f6238f3fe5884abb0cad5d7dc4aaca))

## [0.4.0](https://github.com/microgamma/outis/compare/v0.3.0...v0.4.0) (2026-12-06)

### 🚀 Features

- **contracts:** Relay registry and sender credit on Sonic ([fee40cd](https://github.com/microgamma/outis/commit/fee40cdc13ec7d98f53db5e265d4413aadc10f19))
- **chain:** Outis-chain, the contract over RPC ([706fc2a](https://github.com/microgamma/outis/commit/706fc2ad76319892c9f3807e0708101c7ea8aab6))
- **relay:** Paid mailboxes, checked and charged on Sonic ([a349360](https://github.com/microgamma/outis/commit/a349360131cc3fb37184f968869d301e58c951da))
- **tui:** Find relays in the on-chain registry ([42a6196](https://github.com/microgamma/outis/commit/42a6196c4bcd00887887e3e1d5d5e16e9924068a))
- **stack:** A local chain with the contract, and paid relays ([c45b48e](https://github.com/microgamma/outis/commit/c45b48e22997ed2ac0af534ace20e77daddbba22))
- **relay:** OUTIS_PRICE and OUTIS_CHARGE_EVERY ([a90ae93](https://github.com/microgamma/outis/commit/a90ae9330003fbb68c4d62ea6fb9eaee92f7c4f5))
- **tui:** Read relays from the Sonic testnet deployment by default ([a1b9696](https://github.com/microgamma/outis/commit/a1b969626c6cca70d9e32beb88dd126db108ba5c))

### 📝 Documentation

- Paid mailboxes, the local chain, the new crates ([2e818f4](https://github.com/microgamma/outis/commit/2e818f466c1391485d1736b35bd06efb18834bf4))

### 🤖 CI/CD

- Check the contracts with forge fmt and forge test ([170c839](https://github.com/microgamma/outis/commit/170c83974d88152c8b2ca21ae9f06a82d19c8558))
- Anvil for the chain tests, and a stale-ABI check ([4cf6d69](https://github.com/microgamma/outis/commit/4cf6d69b3dc11d3ffea0fe03ddb95f8efbbe9a82))

## [0.3.0](https://github.com/microgamma/outis/compare/v0.2.0...v0.3.0) (2026-12-06)

### 🚀 Features

- **relay:** Keep mail on the sender's relay and push it on presence ([efb4796](https://github.com/microgamma/outis/commit/efb479671f96932dc8586702ca717c554723d63f))

**BREAKING:** relay protocol 0.3.0; deposits go to the sender's relay.
- **tui:** Default to the public relay, OUTIS_RELAY to pick others ([a69aec5](https://github.com/microgamma/outis/commit/a69aec523528cfe9e5d19bbf1b8bb9219a297ed7))

### 📝 Documentation

- **brief:** Economy and mail on the sender's relay ([59c4ba8](https://github.com/microgamma/outis/commit/59c4ba8edcd7bab81a07931bd6f2f37a7bc1df1d))
- **brief:** The Sonic contract comes after the first public relay ([08667b1](https://github.com/microgamma/outis/commit/08667b1dca9043a1498e81de942815fca9ec675d))

### 🤖 CI/CD

- Deploy each release to the public relays ([ea22814](https://github.com/microgamma/outis/commit/ea22814dc0b2e094f77cd0f50ce8c367be346a2c))

## [0.2.0](https://github.com/microgamma/outis/compare/v0.1.0...v0.2.0) (2026-12-06)

### 🚀 Features

- **core:** Forward secrecy with a double ratchet ([c3db200](https://github.com/microgamma/outis/commit/c3db200c5996557a5ed71de103fd0580861dd45c))

**BREAKING:** inbox records, letters and the direct, relay and
federation protocols changed version; old peers and relays cannot talk
to new ones. Rust 1.96 is now the minimum.

## [0.1.0](https://github.com/microgamma/outis/releases/tag/v0.1.0) (2026-12-06)

### 🚀 Features

- Relay, peer and wallet-delegated identity with encrypted mailbox ([ed43509](https://github.com/microgamma/outis/commit/ed4350929b0885e0c31d913af772ca6a1c4dde44))
- TUI, receipts, WebSocket relay and a local stack with an echo bot ([b31619a](https://github.com/microgamma/outis/commit/b31619aa2423ec1d5bee39c5dc95d4ce64fe19c4))
- Relays share the directory, devices use several relays, sent messages reach your other devices ([3e3b74e](https://github.com/microgamma/outis/commit/3e3b74eb8ea1cbd5a3739f5ef40fa74682797c09))

### 📝 Documentation

- README and AGPL-3.0 license ([945c40a](https://github.com/microgamma/outis/commit/945c40a09f04cc7388fffc4051476d5872e60d28))

### 🤖 CI/CD

- Pull request checks, versioning and GitHub releases ([1fa58f3](https://github.com/microgamma/outis/commit/1fa58f35a3346ba7c6fcc536a83c39ed19beb9c4))
- Push the release commit and tag with GH_TOKEN ([2f7d10c](https://github.com/microgamma/outis/commit/2f7d10cf2d4f267e2ff5634ee84e1c90b99ed802))
- Pin the Rust toolchain; allow the derive's unreachable code ([af00f54](https://github.com/microgamma/outis/commit/af00f5421456c42b6d5a59cb6c835c023f252eb0))

