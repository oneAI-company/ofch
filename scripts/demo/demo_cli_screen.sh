#!/usr/bin/env bash
# Launch a clean macOS Terminal window running a pixel-aligned OFCH CLI showcase
# (using the fictional /tmp/ofch-demo-repos/acme-payments workspace) for website screenshots.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
python3 "$SCRIPT_DIR/seed_demo.py" >/dev/null

DEMO_RENDER="/tmp/ofch-cli-demo-render.py"
cat <<'PY' > "$DEMO_RENDER"
#!/usr/bin/env python3
import re, sys, time

ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
def vlen(s: str) -> int:
    return len(ANSI_RE.sub("", s))

# Set clean window title & clear screen
sys.stdout.write("\x1b]0;acme-payments — ofch\x07\x1b[2J\x1b[H")
print()
print("  \x1b[2malex@macbook acme-payments %\x1b[0m ofch\n")

P = "\x1b[38;2;15;58;46m"
G = "\x1b[38;2;21;107;78m"
D = "\x1b[2m"
B = "\x1b[1m"
R = "\x1b[0m"

def c(bg, fg, ch):
    return f"\x1b[48;2;{bg};38;2;{fg}m {ch} {R}"

C1, C2, C3, C4, C5 = "217;237;229", "182;221;207", "140;194;175", "92;156;134", "31;107;86"
C6 = "15;58;46"
DK, WH = "15;58;46", "255;255;255"

emblem = [
    "   " + c(C1,DK,"1") + c(C2,DK,"0") + c(C4,WH,"9") + c(C3,DK,"7") + c(C1,DK,"0") + "   ",
    c(C2,DK,"8") + c(C3,DK,"8") + c(C4,WH,"6") + c(C5,WH,"2") + c(C6,WH,"5") + c(C2,DK,"1") + "   ",
    c(C1,DK,"0") + c(C3,DK,"9") + c(C4,WH,"9") + c(C6,WH,"5") + c(C4,WH,"7") + "      ",
    "      " + c(C2,DK,"0") + c(C5,WH,"2") + c(C6,WH,"8") + c(C3,DK,"9") + "   ",
    "      " + c(C3,DK,"2") + c(C5,WH,"5") + c(C6,WH,"1") + c(C2,DK,"2") + "   ",
    c(C1,DK,"9") + c(C3,DK,"9") + c(C4,WH,"8") + c(C5,WH,"5") + c(C6,WH,"9") + c(C2,DK,"2") + "   ",
]
info = [
    f"{B}OFCH{R} {D}v0.2.0 · One Fucking Cheap Harness{R}",
    f"{D}Account:{R}   {G}●{R} alex@acme.dev {D}(Acme Engineering){R}",
    f"{D}Model:{R}     {B}gemini-4-neon{R} {D}(effort: auto · theme: pine){R}",
    f"{D}Provider:{R}  {G}Vertex AI{R} {D}(gcloud · acme-prod-ai · global){R}",
    f"{D}Workspace:{R} ~/dev/acme-payments {D}(ofch/idempotent-webhooks){R}",
    f"{D}Type / for live commands · @ for files · auto-check ON{R}",
]

W = 84
print(f"  {P}╭{'─' * W}╮{R}")
for em, line in zip(emblem, info):
    inner = f"  {em} {line}"
    pad = max(1, W - vlen(inner))
    print(f"  {P}│{R}{inner}{' ' * pad}{P}│{R}")
print(f"  {P}╰{'─' * W}╯{R}\n")

print(f"  {G}›{R} Migrate Stripe webhooks to an idempotent Redis queue and run tests")
print(f"    {G}✓{R} {B}bash{R} {D}Inspecting webhook handlers and pytest suite (14 lines){R}")
print(f"    {D}- turn 1 · low · 1.2k ctx (0% cached) · $0.0049 (saved ~$0.006-$0.018) · 3s{R}")
print(f"    {G}✓{R} {B}bash{R} {D}Adding atomic SET NX EX dedup lock in src/webhooks/queue.py{R}")
print(f"    {G}✓{R} {B}check{R} {D}Python (ruff) clean · 0 errors (120ms, 0 extra tokens){R}")
print(f"    {G}✓{R} {B}bash{R} {D}Running pytest tests/test_webhooks.py (42 passed in 0.84s){R}")
print(f"    {D}- turn 3 · low · 4.8k ctx (84% cached) · +$0.0061 (total $0.0182) (saved ~$0.023-$0.068) · 8s{R}\n")

print(f"  Migrated {G}src/webhooks/queue.py{R} and {G}src/webhooks/handler.py{R} to an atomic Redis")
print(f"  idempotency lock. All {B}42 tests pass{R}.\n")
print(f"  {D}┌──────────────────────────┬──────────────────────────────────────────┬──────────────┐{R}")
print(f"  {D}│{R} {B}{G}File{R}                     {D}│{R} {B}{G}Change{R}                                   {D}│{R} {B}{G}Result{R}       {D}│{R}")
print(f"  {D}├──────────────────────────┼──────────────────────────────────────────┼──────────────┤{R}")
print(f"  {D}│{R} src/webhooks/queue.py    {D}│{R} Atomic SET NX EX 86400 event dedup lock  {D}│{R} 1.4ms p99    {D}│{R}")
print(f"  {D}│{R} src/webhooks/handler.py  {D}│{R} Early 200 OK ack on duplicate evt_* IDs  {D}│{R} 0 dupes      {D}│{R}")
print(f"  {D}│{R} tests/test_webhooks.py   {D}│{R} 8 concurrency + replay idempotency tests {D}│{R} 42 passed    {D}│{R}")
print(f"  {D}└──────────────────────────┴──────────────────────────────────────────┴──────────────┘{R}\n")
print(f"  {G}›{R} \x1b[7m \x1b[0m")
print(f"  {D}ofch/idempotent-webhooks · gemini-4-neon (auto) · 4.8k ctx (84% cached) · $0.0182 · saved ~$0.023-$0.068{R}")
sys.stdout.flush()
try:
    time.sleep(300)
except KeyboardInterrupt:
    pass
PY
chmod +x "$DEMO_RENDER"

osascript <<'APPLESCRIPT'
tell application "Terminal"
    activate
    do script "python3 /tmp/ofch-cli-demo-render.py"
    delay 1.8
    set bounds of front window to {120, 90, 990, 720}
end tell
APPLESCRIPT
