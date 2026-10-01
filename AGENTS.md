# Repository Guidelines

## Project Structure & Module Organization
EDInburgh is a Rust workspace with multiple deliverables:
- `shared/`: core DAB+/EDI parsing and domain logic.
- `cli/`, `frame-forwarder/`, `ensemble-directory/`: runnable Rust binaries.
- `wasm/`: WebAssembly wrapper used by the browser UI.
- `web-ui/`: Vue 3 + TypeScript frontend (Vite).
- `python/`: PyO3 bindings.
- `docs/`, `demo/`, `devsupport/`: documentation and local support tooling.

Keep new code inside the closest existing module/crate instead of creating new top-level folders.

## Build, Test, and Development Commands
From repository root:
- `make build` — build all workspace crates (including `edinburgh-wasm` for `wasm32`).
- `make build-release` — optimized release builds.
- `make check` — fast compile checks across workspace.
- `make clippy` — lint with warnings treated as errors.
- `make fmt` — format all Rust code.
- `cargo test --workspace --exclude edinburgh-wasm --exclude edinburgh-pyo3` — run Rust tests.

Frontend (`web-ui/`):
- `bun install`
- `bun dev` (local dev server on port 3001)
- `bun run build`, `bun run lint`, `bun run type-check`

## Coding Style & Naming Conventions
Rust style is enforced with `rustfmt` and `clippy`; keep code clippy-clean.
- Use `snake_case` for modules/functions/files, `CamelCase` for types, `SCREAMING_SNAKE_CASE` for constants.

Frontend style uses ESLint + Oxlint + Prettier.
- Follow `web-ui/src/.editorconfig`: 2 spaces, LF endings, max line length 100.
- Keep Vue composables in `web-ui/src/composables/` and stores in `web-ui/src/stores/`.

## Testing Guidelines
Add unit tests close to implementation (`mod tests`) and integration tests in crate-level `tests/` folders.
Name tests by behavior (example: `parses_fib_crc_errors`).
For wasm/browser coverage, use `wasm-pack test --headless --chrome wasm` when relevant.

## Commit & Pull Request Guidelines
Use short, imperative commit subjects with a type prefix seen in history:
- `refactor: ...`, `docs: ...`, `ci: ...` (and `fix:`/`feat:` when applicable).

PRs should include:
- clear scope and motivation,
- linked issue (if any),
- verification steps/command output,
- screenshots for `web-ui` visual changes.

Keep PRs focused and avoid mixing unrelated crates/components.
