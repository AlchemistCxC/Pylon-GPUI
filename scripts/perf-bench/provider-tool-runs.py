"""Read aggregate #567 metrics from a closed Pylon SQLite snapshot (no payloads leave SQLite)."""

import argparse
import json
from pathlib import Path
import sqlite3


def measure(db):
    total, updates = db.execute(
        "SELECT count(*), count(CASE WHEN event_type='tool.call.updated' THEN 1 END) "
        "FROM canonical_events"
    ).fetchone()
    stats = dict(journal_rows=total, remaining_tool_updates=updates, tool_runs=0,
                 folded_tool_beats=0, matched_compact_rows=0, unit_payload_bytes=0, original_rows=0,
                 complete_pairs=0, paired_journal_payload_bytes=0, paired_unit_payload_bytes=0)

    # The production folder records tool-run segments in the turn.unit. It is authoritative
    # even after pruning; tests and rawOutput-only providers must not be inferred as samples.
    units = db.execute("""
        SELECT u.owner_key, json_extract(u.typed_payload, '$.seqStart'),
               json_extract(u.typed_payload, '$.seqEnd'), json_extract(u.typed_payload, '$.foldedCount'),
               count(*), sum(json_extract(s.value, '$.foldedCount')),
               length(CAST(u.typed_payload AS BLOB)) + length(CAST(u.raw_payload AS BLOB))
        FROM canonical_events u, json_each(u.typed_payload, '$.segments') s
        WHERE u.event_type='turn.unit' AND json_extract(s.value, '$.kind')='tool-run'
        GROUP BY u.owner_key, u.sequence
    """)
    for owner, first, last, folded_rows, runs, beats, unit_bytes in units:
        stats["matched_compact_rows"] += 1
        stats["unit_payload_bytes"] += unit_bytes
        stats["original_rows"] += folded_rows
        stats["tool_runs"] += runs
        stats["folded_tool_beats"] += beats
        count, payload_bytes = db.execute("""
            SELECT count(*), sum(length(CAST(raw_payload AS BLOB)) +
                                 coalesce(length(CAST(typed_payload AS BLOB)), 0))
            FROM canonical_events WHERE owner_key=? AND sequence BETWEEN ? AND ?
              AND event_type!='turn.unit'
        """, (owner, first, last)).fetchone()
        if count == folded_rows:
            stats["complete_pairs"] += 1
            stats["paired_journal_payload_bytes"] += payload_bytes
            stats["paired_unit_payload_bytes"] += unit_bytes
    return stats


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path, help="standalone SQLite backup of pylon-data-v1.sqlite3")
    args = parser.parse_args()
    db_path = args.snapshot.resolve(strict=True)
    wal = Path(str(db_path) + "-wal")
    if wal.exists() and wal.stat().st_size:
        parser.error("uncheckpointed WAL: use a standalone SQLite backup so committed rows are included")
    with sqlite3.connect(db_path.as_uri() + "?mode=ro&immutable=1", uri=True) as db:
        print(json.dumps(measure(db)))


if __name__ == "__main__":
    main()
