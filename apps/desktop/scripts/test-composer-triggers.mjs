import test from "node:test";
import assert from "node:assert/strict";
import {
  buildComposerMenuItems,
  detectComposerTrigger,
  isCurrencyAmountQuery,
  replaceTriggerRange,
  skillReplacementText,
} from "../src/lib/composerTriggers.ts";

const SAMPLE_SKILLS = [
  {
    name: "release",
    description: "Release a new version of ofch",
    path: "/ws/.skills/release/SKILL.md",
    source: "project (.skills)",
    scope: "project",
    user_invocable: true,
    user_invocation_only: false,
    loaded: false,
  },
  {
    name: "review",
    description: "Review git diff carefully",
    path: "/home/.agents/skills/review/SKILL.md",
    source: "personal (~/.agents)",
    scope: "personal",
    user_invocable: true,
    user_invocation_only: true,
    loaded: false,
  },
  {
    name: "terminal",
    description: "Custom terminal helper skill",
    path: "/home/.agents/skills/terminal/SKILL.md",
    source: "personal (~/.agents)",
    scope: "personal",
    user_invocable: true,
    user_invocation_only: false,
    loaded: false,
  },
  {
    name: "agent-internal",
    description: "Background agent-only skill",
    path: "/ws/.agents/skills/agent-internal/SKILL.md",
    source: "project (.agents)",
    scope: "project",
    user_invocable: false,
    user_invocation_only: false,
    loaded: false,
  },
];

test("detectComposerTrigger handles leading slash, mid-prompt slash, and dollar skills", () => {
  assert.deepEqual(detectComposerTrigger("/rel", 4), {
    kind: "slash-command",
    query: "rel",
    rangeStart: 0,
    rangeEnd: 4,
    atPromptStart: true,
  });

  assert.deepEqual(detectComposerTrigger("please run /rel", 15), {
    kind: "slash-command",
    query: "rel",
    rangeStart: 11,
    rangeEnd: 15,
    atPromptStart: false,
  });

  assert.deepEqual(detectComposerTrigger("check ($rev", 11), {
    kind: "skill",
    query: "rev",
    rangeStart: 7,
    rangeEnd: 11,
    atPromptStart: false,
  });
});

test("detectComposerTrigger ignores paths and currency amounts like T3 Code", () => {
  assert.equal(detectComposerTrigger("/usr/local/bin", 4), null);
  assert.equal(detectComposerTrigger("open /etc/hosts", 15), null);
  assert.equal(detectComposerTrigger("costs $5", 8), null);
  assert.equal(detectComposerTrigger("budget $10k", 11), null);
  assert.equal(detectComposerTrigger("plan $20/month", 14), null);
  assert.equal(isCurrencyAmountQuery("9.99"), true);
  assert.equal(isCurrencyAmountQuery("review"), false);
  assert.equal(isCurrencyAmountQuery("2spec"), false);
});

test("buildComposerMenuItems ranks project skills first, filters agent-only, and namespaces collisions", () => {
  const bareSlash = buildComposerMenuItems(detectComposerTrigger("/", 1), SAMPLE_SKILLS);
  assert.equal(bareSlash[0].type, "skill");
  assert.equal(bareSlash[0].label, "/release");
  assert.ok(bareSlash.some((it) => it.type === "slash-command" && it.command === "skills"));
  assert.ok(bareSlash.some((it) => it.type === "skill" && it.label === "/skill:terminal" && it.namespacedSlash));
  assert.ok(!bareSlash.some((it) => it.type === "skill" && it.skill.name === "agent-internal"));

  // Mid-prompt `/` returns skills only (no built-in Desktop commands)
  const midSlash = buildComposerMenuItems(detectComposerTrigger("first /", 7), SAMPLE_SKILLS);
  assert.ok(midSlash.every((it) => it.type === "skill"));
  assert.equal(midSlash[0].label, "/release");

  // Explicit `/skill:` returns skills only with namespaced label
  const skillOnly = buildComposerMenuItems(detectComposerTrigger("/skill:rev", 10), SAMPLE_SKILLS);
  assert.equal(skillOnly.length, 1);
  assert.equal(skillOnly[0].type, "skill");
  assert.equal(skillOnly[0].label, "/skill:review");
  assert.equal(skillOnly[0].namespacedSlash, true);

  // `$` returns skills only with `$` label
  const dollar = buildComposerMenuItems(detectComposerTrigger("use $rev", 8), SAMPLE_SKILLS);
  assert.equal(dollar.length, 1);
  assert.equal(dollar[0].label, "$review");
});

test("replaceTriggerRange and skillReplacementText avoid double spaces and distinguish prompt start vs inline", () => {
  const startTrigger = detectComposerTrigger("/rel patch", 4);
  assert.ok(startTrigger);
  const startItems = buildComposerMenuItems(startTrigger, SAMPLE_SKILLS);
  const startSkill = startItems[0];
  assert.equal(startSkill.type, "skill");
  const startRep = skillReplacementText(startTrigger, startSkill);
  assert.equal(startRep, "/release ");
  // Existing space before "patch" must be swallowed so there is no double space
  assert.deepEqual(replaceTriggerRange("/rel patch", startTrigger.rangeStart, startTrigger.rangeEnd, startRep), {
    text: "/release patch",
    cursor: 9,
  });

  const midTrigger = detectComposerTrigger("please run /rel now", 15);
  assert.ok(midTrigger);
  const midItems = buildComposerMenuItems(midTrigger, SAMPLE_SKILLS);
  const midSkill = midItems[0];
  assert.equal(midSkill.type, "skill");
  const midRep = skillReplacementText(midTrigger, midSkill);
  assert.equal(midRep, "$release ");
  assert.deepEqual(replaceTriggerRange("please run /rel now", midTrigger.rangeStart, midTrigger.rangeEnd, midRep), {
    text: "please run $release now",
    cursor: 20,
  });
});
