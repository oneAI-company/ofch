# OFCH: One Fucking Cheap Harness

Thin Node.js CLI for [One AI Company](https://oneai.company)'s lean server-side agent harness ([oneai.company/harness](https://oneai.company/harness)).

```bash
npx @oneai-company/ofch --help
npm i -g @oneai-company/ofch
ofch login
ofch "fix the failing unit tests"
```

Once a day it asks `oneai.company` whether a newer version exists and prints the update command. It sends nothing but its own version, and stays quiet in scripts, CI and `--json` mode. Turn it off with `OFCH_NO_UPDATE_CHECK=1`.

Full Terminal-Bench 2.1 receipts: [oneai.company/benchmark](https://oneai.company/benchmark).
