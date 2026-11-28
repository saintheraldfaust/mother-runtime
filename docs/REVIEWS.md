# Output assessments

Mother records explicit local operator decisions about retained worker output.
Each record identifies one criterion, the task and worker revisions, a bounded
source digest, check evidence, a reason, and any assessment it replaces. Decisions
are append-only and recoverable from another session.

These are operator assessments, not authenticated human approvals, independent
reviews, or proof that arbitrary natural-language behavior is correct. Check
results retain their narrower process-observation meaning. Assessments do not
complete a task, satisfy legacy file constraints, or copy changes into the project.

## Review in the terminal

After a worker finishes, run the appropriate checks with **v**. Inspect its retained
worktree in Workers, including any visual or manual behavior the commands do not
cover. Then press **e** from Tasks, Workers, Checks or Reviews.

The form shows the retained worktree, source digest, criterion indexes, prior
decisions and up to eight current passing checks. Index **0** is the task objective;
**1** onward are textual acceptance criteria in their stored order. Advanced file
constraints remain separate. Mother supplies the criteria and evidence choices;
you do not need to predict filenames or write a check command.

Choose a criterion and `accept` or `reject`, enter a reason, select a displayed
check number and press **Ctrl-S**. Explain what you inspected, how the evidence
supports this criterion, and any remaining limits. An acceptance requires a current
passing check. A rejection can omit check evidence and describe a manual finding.
A passing build alone does not establish responsive layout or working navigation.

Use Ctrl-Up / Ctrl-Down to scroll the assessment pane. Repeat **e** to assess the
next unaccepted criterion. **Reviews (9)** displays durable decisions, supersession
and source freshness. The aggregate `output_assessed_accepted` becomes true only
when the latest assessment of the objective and every textual criterion accepts
the same current execution, task/worker revisions and covered source digest.

Changing a decision creates a new record referencing its predecessor. The service
rejects an attempt to replace an assessment that has changed since the form loaded.
No assessment is inferred from discovery, opening the form or a worker's summary.

## CLI and MCP

```sh
motherctl reviews preview --execution EXECUTION_ID
motherctl reviews list --task TASK_ID
motherctl reviews inspect --review REVIEW_ID
```

Preview supplies criterion indexes, existing assessment IDs, relevant revisions,
source digest and current check choices. Use those reviewed values when recording:

```sh
motherctl --request-id REVIEW_REQUEST_ID reviews record \
  --execution EXECUTION_ID --criterion 0 --decision accept \
  --reason 'Describe the inspection and the relevance and limits of the attached check.' \
  --check VERIFICATION_ID \
  --expected-task-revision TASK_REVISION \
  --expected-worker-revision WORKER_REVISION \
  --expected-snapshot SOURCE_DIGEST
```

For a replacement, also pass `--expected-review-id PREVIOUS_REVIEW_ID` from the
preview. Repeat `--check` to attach up to eight distinct current passing checks
from this execution. Reasons are required and bounded to 2,048 UTF-8 bytes.
Keep the same request ID and payload for an uncertain retry. Exact replay returns
the original response; use inspect to recheck current freshness.

MCP exposes only `mother_review_get` (`review_id`) and `mother_reviews_list`
(optional `task_id`, `project_id`, `after`, `limit`). No assessment-write or approval
tool is exposed. Same-UID programs still have local operator authority through IPC;
this interface restriction does not authenticate a person.

## Freshness and remaining work

Recording rejects active workers/checks, terminal tasks, stale revisions/source,
unknown criteria, duplicate references and checks from another execution or stale
inputs. Review creation, project revision, audit event and retry response share
one transaction. Task revisions do not change merely to record an assessment.

Single-record inspection rechecks source/revisions and reports freshness separately
from the historical decision. Lists are paginated and explicitly do not recheck
freshness. Source changes, revision changes, missing workspaces or active execution
can make an assessment stale or unavailable. The bounded snapshot exclusions and
point-in-time limits are the same as [command verification](VERIFICATION.md);
dependency changes and host tooling are not fingerprinted.

[Reviewed integration](INTEGRATION.md) applies assessed files and provides a separate
evidence-gated completion action. Recording an assessment still preserves task state.
Mandatory reviewer authentication, independent review and browser certification remain pending.
