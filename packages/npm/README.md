# OFCH: One Fucking Cheap Harness

CLI for [One AI Company](https://oneai.company)'s lean server-side agent harness ([oneai.company/harness](https://oneai.company/harness)).

```bash
npx @oneai-company/ofch --help
npm i -g @oneai-company/ofch
ofch login
ofch "fix the failing unit tests"
```

This package starts the native CLI. Windows, Alpine, and Linux systems older than about 2022 get a simple version without the sandbox, skills, MCP and undo. In a terminal, it asks before every command.

At most once an hour, it asks `oneai.company` whether a newer version exists and prints the update command. It sends nothing but its own version, and stays quiet in scripts, CI and `--json` mode. Turn it off with `OFCH_NO_UPDATE_CHECK=1`.

Full Terminal-Bench 2.1 receipts: [oneai.company/benchmark](https://oneai.company/benchmark).

On Linux, the native CLI contains [Bubblewrap](https://github.com/containers/bubblewrap) (LGPL). See the [third-party notices](https://github.com/oneAI-company/ofch/blob/main/THIRD_PARTY_NOTICES.md).
