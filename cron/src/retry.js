// Second try of the daily run: at 15:00 (Argentina) the Worker looks for today's "Corrida del día"
// and, if its first attempt failed, re-runs only the failed jobs (the same as "Re-run failed jobs"
// in Actions: the failed scrapes and then Publicar). Issues are opened only by that second attempt.
// Kept apart from index.js so `node --test cron/` can check it without the Workers runtime.

const REPO_API = 'https://api.github.com/repos/EzequielRindello/descuentos-rosario';

/** Runs of daily.yml on main created since 00:00 UTC of `now` (the 12:00 run is 15:00 UTC). */
export function todayRunsUrl(now) {
  const day = now.toISOString().slice(0, 10);
  return `${REPO_API}/actions/workflows/daily.yml/runs?branch=main&per_page=1&created=${encodeURIComponent('>=' + day)}`;
}

export function rerunUrl(runId) {
  return `${REPO_API}/actions/runs/${runId}/rerun-failed-jobs`;
}

/**
 * Which run to re-run, from the API's `workflow_runs` (newest first), or null with the reason.
 * Only a finished first attempt that failed: a second failure stays failed (and has its issue).
 */
export function pickRetry(runs) {
  const run = runs && runs[0];
  if (!run) return { id: null, reason: 'no daily run today' };
  if (run.status !== 'completed') return { id: null, reason: `run ${run.id} still ${run.status}` };
  if (run.conclusion !== 'failure') return { id: null, reason: `run ${run.id} ended ${run.conclusion}` };
  if (run.run_attempt !== 1) return { id: null, reason: `run ${run.id} already on attempt ${run.run_attempt}` };
  return { id: run.id, reason: `run ${run.id} failed on its first attempt` };
}
