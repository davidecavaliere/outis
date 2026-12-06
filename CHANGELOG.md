# Changelog

All notable changes to this project are documented here, generated from
[Conventional Commits](https://conventionalcommits.org) by git-cliff.

## [0.3.0](https://github.com/davidecavaliere/outis/compare/v0.2.0...v0.3.0) (2026-12-06)

### 🚀 Features

- **relay:** Keep mail on the sender's relay and push it on presence ([efb4796](https://github.com/davidecavaliere/outis/commit/efb479671f96932dc8586702ca717c554723d63f))

**BREAKING:** relay protocol 0.3.0; deposits go to the sender's relay.
- **tui:** Default to the public relay, OUTIS_RELAY to pick others ([a69aec5](https://github.com/davidecavaliere/outis/commit/a69aec523528cfe9e5d19bbf1b8bb9219a297ed7))

### 📝 Documentation

- **brief:** Economy and mail on the sender's relay ([59c4ba8](https://github.com/davidecavaliere/outis/commit/59c4ba8edcd7bab81a07931bd6f2f37a7bc1df1d))
- **brief:** The Sonic contract comes after the first public relay ([08667b1](https://github.com/davidecavaliere/outis/commit/08667b1dca9043a1498e81de942815fca9ec675d))

### 🤖 CI/CD

- Deploy each release to the public relays ([ea22814](https://github.com/davidecavaliere/outis/commit/ea22814dc0b2e094f77cd0f50ce8c367be346a2c))

## [0.2.0](https://github.com/davidecavaliere/outis/compare/v0.1.0...v0.2.0) (2026-12-06)

### 🚀 Features

- **core:** Forward secrecy with a double ratchet ([c3db200](https://github.com/davidecavaliere/outis/commit/c3db200c5996557a5ed71de103fd0580861dd45c))

**BREAKING:** inbox records, letters and the direct, relay and
federation protocols changed version; old peers and relays cannot talk
to new ones. Rust 1.96 is now the minimum.

## [0.1.0](https://github.com/davidecavaliere/outis/releases/tag/v0.1.0) (2026-12-06)

### 🚀 Features

- Relay, peer and wallet-delegated identity with encrypted mailbox ([ed43509](https://github.com/davidecavaliere/outis/commit/ed4350929b0885e0c31d913af772ca6a1c4dde44))
- TUI, receipts, WebSocket relay and a local stack with an echo bot ([b31619a](https://github.com/davidecavaliere/outis/commit/b31619aa2423ec1d5bee39c5dc95d4ce64fe19c4))
- Relays share the directory, devices use several relays, sent messages reach your other devices ([3e3b74e](https://github.com/davidecavaliere/outis/commit/3e3b74eb8ea1cbd5a3739f5ef40fa74682797c09))

### 📝 Documentation

- README and AGPL-3.0 license ([945c40a](https://github.com/davidecavaliere/outis/commit/945c40a09f04cc7388fffc4051476d5872e60d28))

### 🤖 CI/CD

- Pull request checks, versioning and GitHub releases ([1fa58f3](https://github.com/davidecavaliere/outis/commit/1fa58f35a3346ba7c6fcc536a83c39ed19beb9c4))
- Push the release commit and tag with GH_TOKEN ([2f7d10c](https://github.com/davidecavaliere/outis/commit/2f7d10cf2d4f267e2ff5634ee84e1c90b99ed802))
- Pin the Rust toolchain; allow the derive's unreachable code ([af00f54](https://github.com/davidecavaliere/outis/commit/af00f5421456c42b6d5a59cb6c835c023f252eb0))

