const CLAIM_LIMIT = 5;
const CLAIMED_LABEL = 'claimed';
const UNCLAIMED_LABEL = 'unclaimed';
const RESERVATION_MARKER = /^<!-- windrust-claim:(\d+) -->/;

function labelName(label) {
  return typeof label === 'string' ? label : label.name;
}

async function getIssue(github, repo, issueNumber) {
  const { data } = await github.rest.issues.get({
    ...repo,
    issue_number: issueNumber,
  });
  return data;
}

async function findReservation(github, repo, issueNumber) {
  const pages = github.paginate.iterator(github.rest.issues.listComments, {
    ...repo,
    issue_number: issueNumber,
    per_page: 100,
  });

  let latest;
  for await (const { data: comments } of pages) {
    for (const comment of comments) {
      if (comment.user?.login !== 'github-actions[bot]') continue;
      const match = RESERVATION_MARKER.exec(comment.body || '');
      if (match) {
        latest = {
          id: comment.id,
          owner: Number(match[1]),
        };
      }
    }
  }
  return latest;
}

async function deleteReservation(github, repo, reservation) {
  if (!reservation) return;
  try {
    await github.rest.issues.deleteComment({
      ...repo,
      comment_id: reservation.id,
    });
  } catch (error) {
    if (error.status !== 404) throw error;
  }
}

async function ensureLabel(github, repo, name, color) {
  try {
    await github.rest.issues.getLabel({ ...repo, name });
  } catch (error) {
    if (error.status !== 404) throw error;
    try {
      await github.rest.issues.createLabel({ ...repo, name, color });
    } catch (createError) {
      if (createError.status !== 422) throw createError;
    }
  }
}

async function syncClaimLabels(github, repo, issueNumber, claimed) {
  const issue = await getIssue(github, repo, issueNumber);
  const labels = issue.labels.map(labelName);
  const wanted = claimed ? CLAIMED_LABEL : UNCLAIMED_LABEL;
  const obsolete = claimed ? UNCLAIMED_LABEL : CLAIMED_LABEL;

  if (!labels.includes(wanted)) {
    await ensureLabel(
      github,
      repo,
      wanted,
      claimed ? 'c5def5' : 'c2e0c6',
    );
    await github.rest.issues.addLabels({
      ...repo,
      issue_number: issueNumber,
      labels: [wanted],
    });
  }

  if (labels.includes(obsolete)) {
    try {
      await github.rest.issues.removeLabel({
        ...repo,
        issue_number: issueNumber,
        name: obsolete,
      });
    } catch (error) {
      if (error.status !== 404) throw error;
    }
  }
}

async function countOpenClaims(github, repo, user) {
  const claimedIssues = new Set();
  const filters = [
    { assignee: user.login },
    { assignee: 'none', labels: CLAIMED_LABEL },
  ];

  for (const filter of filters) {
    const pages = github.paginate.iterator(github.rest.issues.listForRepo, {
      ...repo,
      ...filter,
      state: 'open',
      per_page: 100,
    });

    for await (const { data: issues } of pages) {
      for (const issue of issues) {
        if (issue.pull_request) continue;
        if (
          filter.assignee === 'none' &&
          (await findReservation(github, repo, issue.number))?.owner !== user.id
        ) {
          continue;
        }
        claimedIssues.add(issue.number);
        if (claimedIssues.size >= CLAIM_LIMIT) return claimedIssues.size;
      }
    }
  }

  return claimedIssues.size;
}

async function commentOnIssue(github, repo, issueNumber, body) {
  await github.rest.issues.createComment({
    ...repo,
    issue_number: issueNumber,
    body,
    request: { retries: 0 },
  });
}

async function createReservation(github, repo, issueNumber, user) {
  await commentOnIssue(
    github,
    repo,
    issueNumber,
    `<!-- windrust-claim:${user.id} -->\n` +
      `Claimed by @${user.login}. Comment \`/claim\` here to retry assignment or \`/unclaim\` to release the issue.`,
  );
}

async function claimIssue(github, repo, issueNumber, user, options = {}) {
  const issue = await getIssue(github, repo, issueNumber);
  if (issue.pull_request || issue.state !== 'open') return 'unavailable';

  const reservation = await findReservation(github, repo, issueNumber);
  const assigned = issue.assignees.some((person) => person.id === user.id);
  const mine = reservation?.owner === user.id;

  if (assigned || (mine && options.automatic)) {
    await syncClaimLabels(github, repo, issueNumber, true);
    return 'already-claimed';
  }

  if (issue.assignees.length > 0 || (reservation && !mine)) {
    if (options.explicit) {
      await commentOnIssue(github, repo, issueNumber, 'This issue is already claimed.');
    }
    return 'taken';
  }

  if (!mine) {
    const openClaims = await countOpenClaims(github, repo, user);
    if (openClaims >= CLAIM_LIMIT) {
      await commentOnIssue(
        github,
        repo,
        options.feedbackIssueNumber ?? issueNumber,
        `@${user.login}, you've reached the limit of ${CLAIM_LIMIT} open claimed issues. ` +
          'Use `/unclaim` on one before claiming more.',
      );
      return 'limit';
    }
  }

  let assignmentSucceeded = false;
  try {
    const { data: updated } = await github.rest.issues.addAssignees({
      ...repo,
      issue_number: issueNumber,
      assignees: [user.login],
    });
    assignmentSucceeded = updated.assignees.some((person) => person.id === user.id);
  } catch (error) {
    if (error.status !== 422) throw error;
  }

  if (assignmentSucceeded) {
    if (mine) await deleteReservation(github, repo, reservation);
  } else if (!mine) {
    await createReservation(github, repo, issueNumber, user);
  }

  await syncClaimLabels(github, repo, issueNumber, true);
  return 'claimed';
}

async function canManageIssues(github, repo, user) {
  try {
    const { data } = await github.rest.repos.getCollaboratorPermissionLevel({
      ...repo,
      username: user.login,
    });
    return ['admin', 'maintain', 'write'].includes(data.permission) || data.role_name === 'triage';
  } catch (error) {
    if (error.status === 403 || error.status === 404) return false;
    throw error;
  }
}

async function unclaimIssue(github, repo, issueNumber, user) {
  const issue = await getIssue(github, repo, issueNumber);
  if (issue.pull_request) return 'unavailable';

  const reservation = await findReservation(github, repo, issueNumber);
  const assigned = issue.assignees.some((person) => person.id === user.id);
  const mine = reservation?.owner === user.id;
  const manager = !assigned && !mine && await canManageIssues(github, repo, user);

  if (!assigned && !mine && !manager) return 'not-claimed';

  let assignees = [];
  if (assigned) {
    assignees = [user.login];
  } else if (manager) {
    assignees = issue.assignees.map((person) => person.login);
  }
  if (assignees.length > 0) {
    try {
      await github.rest.issues.removeAssignees({
        ...repo,
        issue_number: issueNumber,
        assignees,
      });
    } catch (error) {
      if (error.status !== 422) throw error;
    }
  }
  if (mine || (manager && reservation)) await deleteReservation(github, repo, reservation);

  const updated = await getIssue(github, repo, issueNumber);
  const remainingReservation = await findReservation(github, repo, issueNumber);
  await syncClaimLabels(
    github,
    repo,
    issueNumber,
    updated.assignees.length > 0 || Boolean(remainingReservation),
  );
  return 'unclaimed';
}

async function syncIssueState(github, repo, issueNumber) {
  const issue = await getIssue(github, repo, issueNumber);
  if (issue.pull_request) return { open: false, claimed: false };

  const reservation = await findReservation(github, repo, issueNumber);
  if (issue.assignees.length > 0 && reservation) {
    await deleteReservation(github, repo, reservation);
  }

  const updated = await getIssue(github, repo, issueNumber);
  const remainingReservation = await findReservation(github, repo, issueNumber);
  const claimed = updated.assignees.length > 0 || Boolean(remainingReservation);
  await syncClaimLabels(github, repo, issueNumber, claimed);
  return { open: updated.state === 'open', claimed };
}

async function* closingIssues(github, repo, pullNumber) {
  let after = null;
  do {
    const { repository } = await github.graphql(
      `query($owner: String!, $repo: String!, $number: Int!, $after: String) {
        repository(owner: $owner, name: $repo) {
          pullRequest(number: $number) {
            state
            closingIssuesReferences(first: 100, after: $after) {
              nodes {
                number
                repository { nameWithOwner }
              }
              pageInfo { hasNextPage endCursor }
            }
          }
        }
      }`,
      { ...repo, number: pullNumber, after },
    );

    const pullRequest = repository.pullRequest;
    if (!pullRequest || pullRequest.state !== 'OPEN') return;
    const { nodes, pageInfo } = pullRequest.closingIssuesReferences;
    for (const issue of nodes) {
      if (issue.repository.nameWithOwner === `${repo.owner}/${repo.repo}`) {
        yield issue.number;
      }
    }
    after = pageInfo.hasNextPage ? pageInfo.endCursor : null;
  } while (after);
}

export async function handleClaims(payload, github) {
  const { action, repository, issue, comment, pull_request: pullRequest } = payload;
  const repo = {
    owner: repository.owner.login,
    repo: repository.name,
  };

  if (pullRequest) {
    if (
      pullRequest.base.ref !== repository.default_branch ||
      pullRequest.user?.type !== 'User'
    ) {
      return {};
    }
    for await (const issueNumber of closingIssues(github, repo, pullRequest.number)) {
      const result = await claimIssue(github, repo, issueNumber, pullRequest.user, {
        automatic: true,
        feedbackIssueNumber: pullRequest.number,
      });
      if (result === 'limit') return {};
    }
    return {};
  }

  if (comment) {
    if (!issue || issue.pull_request) return {};
    if (comment.user?.type !== 'User') return {};

    const command = comment.body.trim();
    if (command === '/claim') {
      const result = await claimIssue(github, repo, issue.number, comment.user, { explicit: true });
      if (result === 'claimed' || result === 'already-claimed') {
        return { scaffoldIssue: issue.number };
      }
    } else if (command === '/unclaim') {
      await unclaimIssue(github, repo, issue.number, comment.user);
    }
    return {};
  }

  if (issue && !issue.pull_request) {
    const current = await syncIssueState(github, repo, issue.number);
    if (action === 'assigned' && current.open && current.claimed) {
      return { scaffoldIssue: issue.number };
    }
  }
  return {};
}
