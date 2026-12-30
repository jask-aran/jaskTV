/** Whether a key on a focused control is the control's own activation, not the app's. */
export function controlActivatesNatively(target, key) {
  return !!target?.closest?.('button, a[href], input, textarea, select, summary, [role="button"]') && (key === "Enter" || key === " ");
}

/** Releases the active screen's takeover before another screen takes over; false when there is nothing to switch. */
export function releaseForSwitch(activeCanvas, nextCanvas, release) {
  if (!activeCanvas || activeCanvas === nextCanvas) return false;
  release?.();
  return true;
}
