# MinkaShell

Scoped notes for `MinkaShell/`. The root `AGENTS.md` applies here as well, and says how these files
are organised.

Session shell: bar, dock, start menu, calendar/status/battery popovers, notifications.
`dist/minkashell` execs `minka-keep minkashell`, which runs it from MinkaDE's one binary
(`minka minkashell`), logs to `~/.local/state/minka/minkashell.log`, and restarts it when it
dies (after 1, 2, 4, 8, 16, then every 30 s). There is no Quickshell fallback (24/11/2026).

- The launcher and the keeper that restarts it are in `packaging/AGENTS.md`; how its IPC events
  arrive, in `MinkaIPC/AGENTS.md`.

Anything drawn follows `docs/agents/ui.md` (Proustite colours, Material 3 Expressive widgets,
density), and the toolkit's own notes are in `docs/agents/antiwebui.md`: read both before changing
what a window shows.
