import assert from 'node:assert/strict';
import { test } from 'node:test';

import { pickRetry, rerunUrl, todayRunsUrl } from '../src/retry.js';

const run = (fields) => ({ id: 7, status: 'completed', conclusion: 'failure', run_attempt: 1, ...fields });

test('a first attempt that failed is re-run', () => {
  assert.equal(pickRetry([run({}), run({ id: 6, conclusion: 'success' })]).id, 7);
});

test('nothing is re-run without a failed, finished first attempt', () => {
  assert.equal(pickRetry([]).id, null);
  assert.equal(pickRetry(undefined).id, null);
  assert.equal(pickRetry([run({ conclusion: 'success' })]).id, null);
  assert.equal(pickRetry([run({ conclusion: 'cancelled' })]).id, null);
  assert.equal(pickRetry([run({ status: 'in_progress', conclusion: null })]).id, null);
  assert.equal(pickRetry([run({ run_attempt: 2 })]).id, null, 'second failure stays failed');
});

test('runs are looked up from 00:00 UTC of the same day', () => {
  const url = new URL(todayRunsUrl(new Date('2026-12-21T18:00:00Z')));
  assert.equal(url.pathname, '/repos/EzequielRindello/descuentos-rosario/actions/workflows/daily.yml/runs');
  assert.equal(url.searchParams.get('created'), '>=2026-12-21');
  assert.equal(url.searchParams.get('branch'), 'main');
  assert.equal(rerunUrl(7), 'https://api.github.com/repos/EzequielRindello/descuentos-rosario/actions/runs/7/rerun-failed-jobs');
});
