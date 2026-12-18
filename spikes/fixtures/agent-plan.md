---
title: Billing service migration plan
owner: platform-agent
status: in-progress
tags: [billing, postgres, migration]
---

# Billing service migration

This plan moves the **billing service** from the legacy *monolith* to its own
service. It was written by an agent and reviewed by a human; ~~the old cron
jobs~~ are retired at the end. Run `make migrate` only after step 3, and read
***both*** warnings below first.

## Goals

1. Zero downtime during cut-over.
2. Keep every invoice **byte-identical**, including `\r\n` line endings in
   exported CSV files.
3. Retire the nightly `reconcile.sh` job.

### Non-goals

- Changing the invoice format.
- Moving the *reporting* database (tracked in [the reporting plan](reporting-plan.md)).
  - Its schema stays as it is.
    - Even the `legacy_totals` view.
- Anything in the `payments` repo.

#### Owners

| Area | Owner | Reviewer |
|:-----|:-----:|---------:|
| Schema | platform-agent | @dana |
| Cut-over | ops-agent | @lee |
| Rollback | ops-agent | @dana |

##### Glossary

*Ledger*: the append-only table of invoice events.

###### Last reviewed 2026-12-15

## Tasks

- [x] Snapshot the production schema
- [x] Write the dual-write shim
- [ ] Backfill invoices older than 2024
  - [ ] Dry run on staging
  - [x] Check row counts with `SELECT count(*)`
- [ ] Switch reads to the new service
- [ ] Delete the shim

## Risks

> The backfill holds a lock on `invoices` for up to 40 s per batch.
> Run it outside business hours.
>
> > Nested note from the reviewer: batch size 5,000 was measured on staging.

> [!NOTE]
> The shim writes to both databases; reads still go to the monolith.

> [!TIP]
> Use `--dry-run` first. It prints the SQL without running it.

> [!IMPORTANT]
> Every step needs a **rollback** line in the runbook before it starts.

> [!WARNING]
> Do not run the backfill while the nightly export is running.

> [!CAUTION]
> Dropping `legacy_invoices` is irreversible. Take a snapshot first.

## Implementation

The shim, in Rust:

```rust
/// Writes an invoice to both stores; the old store stays authoritative.
pub fn dual_write(inv: &Invoice, old: &mut Db, new: &mut Db) -> Result<(), Error> {
    old.insert(inv)?;
    if let Err(e) = new.insert(inv) {
        log::warn!("new store failed: {e}"); // keep going
    }
    Ok(())
}
```

The backfill driver, in Python:

```python
def backfill(conn, since: str, batch: int = 5000) -> int:
    """Copy invoices newer than `since`, one batch at a time."""
    total = 0
    for rows in conn.batches("SELECT * FROM invoices WHERE created >= %s", since, batch):
        total += len(rows)
    return total
```

The cut-over script:

```bash
#!/usr/bin/env bash
set -euo pipefail
export SERVICE=billing
psql "$DATABASE_URL" -c "ALTER TABLE invoices SET (fillfactor = 90);"
echo "cut-over done at $(date -Is)"
```

The flow:

```mermaid
graph LR
    Client --> Monolith
    Monolith -->|dual write| NewService
    NewService --> Postgres
```

    an indented code block
    stays monospace too

## Measurements

| Step | Rows | Time | Notes |
|------|-----:|:----:|-------|
| Snapshot | 1,204,331 | 4 min | from the replica |
| Backfill (staging) | 980,112 | 38 min | batch 5,000 |
| Verify | 980,112 | 2 min | counts match |

A wide table that does not fit the column:

| Endpoint | Method | Auth | Rate limit | Timeout | Retries | Owner | Since | Deprecated | Replacement |
|---|---|---|---|---|---|---|---|---|---|
| /v1/invoices | GET | token | 100/s | 2 s | 3 | billing | 2019 | yes | /v2/invoices |
| /v2/invoices | GET | token | 500/s | 1 s | 2 | billing | 2026 | no | — |

## Links

- Inline: [the runbook](https://wiki.example.com/billing/runbook)
- Autolink: <https://status.example.com>
- Bare URL: https://grafana.example.com/d/billing?orgId=1 and www.example.org
- Email: <ops@example.com> and [mail the owner](mailto:dana@example.com?subject=Billing)
- Reference: [the ADR][adr]
- Relative: [reporting plan](reporting-plan.md) and [setup notes](notes/setup.txt)
- Anchor: [jump to Tasks](#tasks)
- Hostile, all refused: [run](javascript:alert(1)), [data](data:text/html,hi),
  [file](file:///usr/bin/xterm), [script](./deploy.sh), [desktop](./evil.desktop),
  [ssh](ssh://-oProxyCommand=calc/x), [attach](mailto:a@example.com?attach=/etc/passwd),
  [network path](//evil.example/x.md), [drive](C:/x.md), [query](notes.md?q=1),
  [userinfo](https://bank.example@evil.example/), [mixed case](JaVaScRiPt:alert(1))

[adr]: https://adr.example.com/0042 "ADR 42"

## Images

![Architecture diagram](docs/architecture.png)

## Raw HTML and the rest

<details>
<summary>Raw HTML stays literal</summary>
<b>not bold</b>
</details>

A line with a hard break at the end  
uses two trailing spaces.\
And this one used a backslash.

Footnotes stay plain[^1] and so does $E = mc^2$ math.

[^1]: A footnote definition.

Escaped \*not italic\* and \`not code\`.

---

Setext heading
==============

Final paragraph. Typing here should render as you type.
