import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'

// Behavioral tests live alongside the shared action in RemakeLive/.github.
const workflow = readFileSync(new URL('../.github/workflows/issue-claims.yml', import.meta.url), 'utf8')
const claim = workflow.split('\n  scaffold:')[0]

test('commands and expiry share a queue and use only pinned code', () => {
  assert.match(claim, /group: issue-claims\s+queue: max/)
  assert.match(claim, /schedule:\s+- cron:/)
  assert.match(claim, /workflow_dispatch:/)
  assert.match(claim, /uses: RemakeLive\/\.github\/issue-claims@[a-f0-9]{40}\s*$/)
  assert.doesNotMatch(claim, /checkout|\brun:|\bscript:|contents: write|pull-requests: write/)
})

test('only new human commands on open issues reach the handler', () => {
  assert.match(claim, /issue_comment:\s+types: \[created\]/)
  for (const guard of ["issue.state == 'open'", 'issue.pull_request == null',
    "comment.user.type == 'User'", "comment.body, '/claim'", "comment.body, '/unclaim'"]) {
    assert.ok(claim.includes(guard), guard)
  }
})

test('only same-repository PRs qualify and scaffolding stays separate', () => {
  assert.match(claim, /pull_request.head.repo.full_name == github.repository/)
  assert.match(workflow, /needs.claim.outputs.scaffold-issue != ''/)
})
