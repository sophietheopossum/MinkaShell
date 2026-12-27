# MinkaShell

Scoped notes for `MinkaShell/`. The root `AGENTS.md` applies here as well, and says how these files
are organised.

Session shell: bar, dock, start menu, calendar/status/battery popovers, notifications.
`dist/minkashell` execs `minka-keep minkashell`, which runs it from MinkaDE's one binary
(`minka minkashell`), logs to `~/.local/state/minka/minkashell.log`, and restarts it when it
dies (after 1, 2, 4, 8, 16, then every 30 s). There is no Quickshell fallback (24/11/2026).

- The launcher and the keeper that restarts it are in `packaging/AGENTS.md`; how its IPC events
  arrive, in `MinkaIPC/AGENTS.md`.

- **`AppState::view` changes at every title of every window**, several times a second while a
  terminal draws a spinner in its own. A view that reads it straight in a `dyn_view` is built again
  each time. Put a `memo` of what the view shows between the two (`bar::focused_title`), or key a
  list by it (`dock::Chip`).

Anything drawn follows `docs/agents/ui.md` (Proustite colours, Material 3 Expressive widgets,
density), and the toolkit's own notes are in `docs/agents/antiwebui.md`: read both before changing
what a window shows.
