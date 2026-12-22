const MINUTE_MS = 60_000;

export const FIRST_CHECK_MS = 8_000;
/** How often to compare against the clock. One long timer would stand still while the Mac sleeps. */
export const TICK_MS = MINUTE_MS;

/** Time until the next check. After a failure it tries again soon, but only once, in case the computer stays offline. */
export function waitAfterCheck(worked: boolean, failedBefore: boolean): number {
  return worked || failedBefore ? 60 * MINUTE_MS : 2 * MINUTE_MS;
}

/** Runs `check` when it is due, however often it is called. `check` tells whether it worked. */
export function createUpdateSchedule(check: () => Promise<boolean>, now: () => number = Date.now) {
  let next = now() + FIRST_CHECK_MS;
  let failedBefore = false;
  let running = false;
  return async function runIfDue(): Promise<void> {
    if (running || now() < next) return;
    running = true;
    const worked = await check().catch(() => false);
    next = now() + waitAfterCheck(worked, failedBefore);
    failedBefore = !worked;
    running = false;
  };
}
