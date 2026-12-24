import assert from "node:assert/strict";
import test from "node:test";

import { handleClaims } from "./issue-claims.mjs";

function makeGithub({ assignable = true, permission = "read", roleName } = {}) {
  const user = { id: 42, login: "external-user", type: "User" };
  const issue = {
    number: 7,
    state: "open",
    labels: [],
    assignees: []
  };
  const calls = { removeAssignees: [] };
  const comments = [];
  const labels = new Set();
  const api = {
    get: async ({ issue_number }) => ({
      data: structuredClone({ ...issue, number: issue_number, pull_request: null })
    }),
    listComments: async () => ({ data: structuredClone(comments) }),
    deleteComment: async ({ comment_id }) => {
      const index = comments.findIndex((comment) => comment.id === comment_id);
      if (index < 0) {
        const error = new Error("not found");
        error.status = 404;
        throw error;
      }
      comments.splice(index, 1);
      return {};
    },
    getLabel: async ({ name }) => {
      if (!labels.has(name)) {
        const error = new Error("missing");
        error.status = 404;
        throw error;
      }
      return { data: { name } };
    },
    createLabel: async ({ name }) => {
      labels.add(name);
      return { data: { name } };
    },
    addLabels: async ({ labels: names }) => {
      for (const name of names) {
        if (!issue.labels.some((label) => label.name === name)) issue.labels.push({ name });
      }
      return { data: {} };
    },
    removeLabel: async ({ name }) => {
      issue.labels = issue.labels.filter((label) => label.name !== name);
      return { data: {} };
    },
    addAssignees: async () => {
      if (!assignable) {
        const error = new Error("cannot assign");
        error.status = 422;
        throw error;
      }
      if (!issue.assignees.some((person) => person.id === user.id)) issue.assignees.push(user);
      return { data: structuredClone(issue) };
    },
    removeAssignees: async ({ assignees }) => {
      calls.removeAssignees.push([...assignees]);
      issue.assignees = issue.assignees.filter((person) => !assignees.includes(person.login));
      return { data: structuredClone(issue) };
    },
    createComment: async ({ body }) => {
      comments.push({ id: comments.length + 1, body, user: { login: "github-actions[bot]" } });
      return { data: {} };
    },
    listForRepo: async (params) => {
      let include = false;
      if (params.assignee === user.login) include = issue.assignees.some((person) => person.id === user.id);
      if (params.assignee === "none") {
        include = issue.assignees.length === 0 && issue.labels.some((label) => label.name === "claimed");
      }
      return { data: include ? [structuredClone(issue)] : [] };
    }
  };
  const github = {
    rest: {
      issues: api,
      repos: {
        getCollaboratorPermissionLevel: async () => ({
          data: { permission, ...(roleName ? { role_name: roleName } : {}) }
        })
      }
    },
    paginate: {
      iterator: async function* (fn, params) {
        yield await fn(params);
      }
    }
  };
  const payload = {
    repository: { owner: { login: "o" }, name: "r", default_branch: "main" },
    issue: { number: 7, pull_request: null, state: "open" },
    comment: { body: "/claim", user }
  };
  return { github, payload, issue, comments, user, calls };
}

test("claim assigns an open issue and requests a scaffold", async () => {
  const fixture = makeGithub();
  const result = await handleClaims(fixture.payload, fixture.github);
  assert.equal(result.scaffoldIssue, 7);
  assert.equal(fixture.issue.assignees[0]?.id, 42);
  assert.deepEqual(fixture.issue.labels.map((label) => label.name), ["claimed"]);
  assert.equal(fixture.comments.length, 0);
});

test("reservation-only claim is idempotent and self-unclaimable", async () => {
  const fixture = makeGithub({ assignable: false });
  await handleClaims(fixture.payload, fixture.github);
  assert.equal(fixture.issue.assignees.length, 0);
  assert.equal(fixture.comments.length, 1);
  await handleClaims(fixture.payload, fixture.github);
  assert.equal(fixture.comments.length, 1, "retrying /claim must not duplicate reservations");
  fixture.payload.comment.body = "/unclaim";
  await handleClaims(fixture.payload, fixture.github);
  assert.equal(fixture.comments.length, 0);
  assert.deepEqual(fixture.issue.labels.map((label) => label.name), ["unclaimed"]);
});

test("maintainers can release another contributor's claim", async () => {
  const fixture = makeGithub({ permission: "maintain" });
  fixture.issue.assignees.push({ id: 9, login: "claimed-user", type: "User" });
  fixture.payload.comment.user = { id: 100, login: "maintainer", type: "User" };
  fixture.payload.comment.body = "/unclaim";
  await handleClaims(fixture.payload, fixture.github);
  assert.deepEqual(fixture.calls.removeAssignees, [["claimed-user"]]);
  assert.equal(fixture.issue.assignees.length, 0);
  assert.deepEqual(fixture.issue.labels.map((label) => label.name), ["unclaimed"]);
});

test("triage role can release another contributor's claim", async () => {
  const fixture = makeGithub({ permission: "read", roleName: "triage" });
  fixture.issue.assignees.push({ id: 9, login: "claimed-user", type: "User" });
  fixture.payload.comment.user = { id: 100, login: "triage-user", type: "User" };
  fixture.payload.comment.body = "/unclaim";
  await handleClaims(fixture.payload, fixture.github);
  assert.deepEqual(fixture.calls.removeAssignees, [["claimed-user"]]);
  assert.equal(fixture.issue.assignees.length, 0);
});

test("users without repository permissions cannot release another contributor", async () => {
  const fixture = makeGithub({ permission: "read" });
  fixture.issue.assignees.push({ id: 9, login: "claimed-user", type: "User" });
  fixture.payload.comment.user = { id: 100, login: "random-user", type: "User" };
  fixture.payload.comment.body = "/unclaim";
  await handleClaims(fixture.payload, fixture.github);
  assert.deepEqual(fixture.calls.removeAssignees, []);
  assert.equal(fixture.issue.assignees.length, 1);
});

test("reservation release does not remove a contributor assigned manually", async () => {
  const fixture = makeGithub({ assignable: false });
  await handleClaims(fixture.payload, fixture.github);
  fixture.issue.assignees.push({ id: 9, login: "manual-assignee", type: "User" });
  fixture.payload.comment.body = "/unclaim";
  await handleClaims(fixture.payload, fixture.github);
  assert.deepEqual(fixture.calls.removeAssignees, []);
  assert.deepEqual(fixture.issue.assignees.map((person) => person.login), ["manual-assignee"]);
  assert.equal(fixture.comments.length, 0);
  assert.deepEqual(fixture.issue.labels.map((label) => label.name), ["claimed"]);
});

for (const assigned of [true, false]) {
  test(`assigned event scaffolds only when the issue remains claimed (${assigned})`, async () => {
    const fixture = makeGithub();
    if (assigned) fixture.issue.assignees.push({ id: 9, login: "assigned-user", type: "User" });
    delete fixture.payload.comment;
    fixture.payload.action = "assigned";
    const result = await handleClaims(fixture.payload, fixture.github);
    assert.equal(result.scaffoldIssue, assigned ? 7 : undefined);
  });
}
