import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';

import worker from '../src/index.js';
import { nextAction, rerunUrl, todayRunsUrl } from '../src/retry.js';

const RETRY_CRON = '0 16-23 * * *';
const run = (fields) => ({ id: 7, status: 'completed', conclusion: 'failure', run_attempt: 1, ...fields });

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

/** Runs the hourly check against a fake GitHub and returns the POSTs it made. */
async function hourlyCheck(runs) {
  const posts = [];
  globalThis.fetch = async (url, options = {}) => {
    if (options.method !== 'POST') return Response.json({ workflow_runs: runs });
    posts.push(String(url));
    return new Response(null, { status: 204 });
  };
  await worker.scheduled({ cron: RETRY_CRON }, { GITHUB_TOKEN: 'test' });
  return posts;
}

test('a failed run is re-run on any attempt', () => {
  assert.equal(nextAction([run({}), run({ id: 6, conclusion: 'success' })]).id, 7);
  assert.equal(nextAction([run({ run_attempt: 4 })]).action, 'rerun');
});

test('a missing run is started', () => {
  assert.equal(nextAction([]).action, 'dispatch');
});

test('nothing is done while it runs, when it ended well or on an unexpected answer', () => {
  assert.equal(nextAction([run({ conclusion: 'success' })]).action, 'none');
  assert.equal(nextAction([run({ conclusion: 'cancelled' })]).action, 'none');
  assert.equal(nextAction([run({ status: 'in_progress', conclusion: null })]).action, 'none');
  assert.equal(nextAction([run({ status: 'queued', conclusion: null, run_attempt: 2 })]).action, 'none');
  assert.equal(nextAction(undefined).action, 'none');
});

test('the hourly check makes only the call it needs', async () => {
  assert.deepEqual(await hourlyCheck([run({ run_attempt: 2 })]), [rerunUrl(7)]);
  assert.deepEqual(await hourlyCheck([run({ conclusion: 'success' })]), []);
  const [dispatch, ...rest] = await hourlyCheck([]);
  assert.match(dispatch, /daily\.yml\/dispatches$/);
  assert.deepEqual(rest, []);
});

test('the retry cron is one of the configured triggers', () => {
  const config = readFileSync(new URL('../wrangler.jsonc', import.meta.url), 'utf8');
  assert.ok(config.includes(`"${RETRY_CRON}"`));
});

test('runs are looked up from 00:00 in Argentina of the same day', () => {
  for (const now of ['2026-12-21T16:00:00Z', '2026-12-21T23:00:30Z']) {
    const url = new URL(todayRunsUrl(new Date(now)));
    assert.equal(url.pathname, '/repos/EzequielRindello/descuentos-rosario/actions/workflows/daily.yml/runs');
    assert.equal(url.searchParams.get('created'), '>=2026-12-21T03:00:00Z');
    assert.equal(url.searchParams.get('branch'), 'main');
  }
  assert.equal(rerunUrl(7), 'https://api.github.com/repos/EzequielRindello/descuentos-rosario/actions/runs/7/rerun-failed-jobs');
});
