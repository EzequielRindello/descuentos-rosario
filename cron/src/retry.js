// Retries of the daily run: every hour from 13:00 to 20:00 (Argentina) the Worker looks for today's
// "Corrida del día". If it failed, it re-runs only the failed jobs (the same as "Re-run failed jobs"
// in Actions: the failed scrapes and then Publicar); if it never started, it starts it.
// Issues are opened only from 20:00 on, the last retry (scrape.yml and deploy.yml).
// Kept apart from index.js so `node --test cron/` can check it without the Workers runtime.

const REPO_API = 'https://api.github.com/repos/EzequielRindello/descuentos-rosario';

/**
 * Newest run of daily.yml on main created since 00:00 in Argentina (03:00 UTC) of `now`. Only valid
 * while Argentina and UTC share the date (before 21:00), which is why the last retry is at 20:00.
 */
export function todayRunsUrl(now) {
  const since = `${now.toISOString().slice(0, 10)}T03:00:00Z`;
  return `${REPO_API}/actions/workflows/daily.yml/runs?branch=main&per_page=1&created=${encodeURIComponent('>=' + since)}`;
}

export function rerunUrl(runId) {
  return `${REPO_API}/actions/runs/${runId}/rerun-failed-jobs`;
}

/**
 * What to do with today's run, from the API's `workflow_runs` (newest first): 'dispatch' if there is
 * none, 'rerun' (with its id) if it finished and failed, whatever the attempt, else 'none'.
 */
export function nextAction(runs) {
  if (!Array.isArray(runs)) return { action: 'none', reason: 'unexpected answer from GitHub' };
  const run = runs[0];
  if (!run) return { action: 'dispatch', reason: 'no daily run today' };
  if (run.status !== 'completed') return { action: 'none', reason: `run ${run.id} still ${run.status}` };
  const reason = `run ${run.id} ended ${run.conclusion} on attempt ${run.run_attempt}`;
  if (run.conclusion !== 'failure') return { action: 'none', reason };
  return { action: 'rerun', id: run.id, reason };
}
