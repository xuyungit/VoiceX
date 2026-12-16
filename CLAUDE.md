# VoiceX development

@AGENTS.md

The default desktop client is Rust + GPUI. On macOS and Windows, run
`cargo xtask --help` from the repository root. The [development guide](docs/development.md)
covers prerequisites, build outputs, debugging and tests. Native development
and packaging require no Node.js, pnpm or Tauri CLI.

- Use `cargo xtask dev --build-only` to compile without launching. For an isolated
  test profile use `cargo xtask lab`. Both `dev` and `release` launch with the
  installed app's data, sync and retention settings.
- Follow the shared [repository guidelines](AGENTS.md) for pre-commit checks,
  test scope and commit conventions.
- Use `cargo xtask package` for a local test installer. Follow the
  [release guide](RELEASE.md) for versioning, signing and publication.

## Legacy Vue and Tauri client

Use the [legacy instructions](docs/development.md#legacy-tauri-client) only
when working on the retained client. Keep Vue specs next to the source as
`*.spec.ts`. Use TypeScript with `<script setup>`, two-space indentation,
single quotes and the file's existing semicolon style. Use PascalCase for
components, kebab-case for routes, camelCase for Pinia stores and
SCREAMING_SNAKE_CASE for constants. Prefer scoped styles and reuse tokens
from `src/styles/main.css`. Keep legacy HUD styling in `src/hud/`.

## Pull requests

Summarize the change, link relevant issues and include screenshots for UI
changes. Report tests by platform, risks and any deferred work.
