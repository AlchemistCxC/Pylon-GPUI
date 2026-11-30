-- A narrow, durable index over journal facts and the trim ledger. No payloads.
CREATE TABLE IF NOT EXISTS rollup_pending_units (
    sequence INTEGER NOT NULL,
    owner_key TEXT NOT NULL,
    PRIMARY KEY (sequence, owner_key)
) WITHOUT ROWID;

CREATE VIEW IF NOT EXISTS rollup_eligible_units AS
    SELECT e.sequence, e.owner_key
    FROM canonical_events e
    WHERE e.event_type = 'turn.unit'
      AND NOT EXISTS (
          SELECT 1 FROM rollup_migration_state s
          WHERE s.owner_key = e.owner_key
            AND s.unit_event_id = e.owner_key || '#' || e.sequence
            AND s.state IN ('trimmed', 'mismatch')
      );

CREATE TRIGGER IF NOT EXISTS rollup_queue_event_insert AFTER INSERT ON canonical_events
WHEN NEW.event_type = 'turn.unit'
BEGIN
    INSERT OR IGNORE INTO rollup_pending_units
    SELECT sequence, owner_key FROM rollup_eligible_units
    WHERE owner_key = NEW.owner_key AND sequence = NEW.sequence;
END;

CREATE TRIGGER IF NOT EXISTS rollup_queue_event_delete AFTER DELETE ON canonical_events
WHEN OLD.event_type = 'turn.unit'
BEGIN
    DELETE FROM rollup_pending_units WHERE sequence = OLD.sequence AND owner_key = OLD.owner_key;
END;

CREATE TRIGGER IF NOT EXISTS rollup_queue_event_update AFTER UPDATE OF event_type, owner_key, sequence ON canonical_events
WHEN OLD.event_type = 'turn.unit' OR NEW.event_type = 'turn.unit'
BEGIN
    DELETE FROM rollup_pending_units WHERE sequence = OLD.sequence AND owner_key = OLD.owner_key;
    INSERT OR IGNORE INTO rollup_pending_units
    SELECT sequence, owner_key FROM rollup_eligible_units
    WHERE owner_key = NEW.owner_key AND sequence = NEW.sequence;
END;

-- The sequence suffix narrows the seek. Full ID equality prevents malformed
-- historical IDs (such as '#12x') from being interpreted as a different unit.
-- Remove the complete owner prefix so even legacy keys containing NUL round-trip.
CREATE TRIGGER IF NOT EXISTS rollup_queue_state_insert AFTER INSERT ON rollup_migration_state
WHEN NEW.state IN ('trimmed', 'mismatch')
BEGIN
    DELETE FROM rollup_pending_units
    WHERE sequence = CAST(replace(NEW.unit_event_id, NEW.owner_key || '#', '') AS INTEGER)
      AND owner_key = NEW.owner_key AND owner_key || '#' || sequence = NEW.unit_event_id;
END;

CREATE TRIGGER IF NOT EXISTS rollup_queue_state_delete AFTER DELETE ON rollup_migration_state
WHEN OLD.state IN ('trimmed', 'mismatch')
BEGIN
    INSERT OR IGNORE INTO rollup_pending_units
    SELECT sequence, owner_key FROM rollup_eligible_units
    WHERE sequence = CAST(replace(OLD.unit_event_id, OLD.owner_key || '#', '') AS INTEGER)
      AND owner_key = OLD.owner_key AND owner_key || '#' || sequence = OLD.unit_event_id;
END;

CREATE TRIGGER IF NOT EXISTS rollup_queue_state_update AFTER UPDATE OF state, owner_key, unit_event_id ON rollup_migration_state
BEGIN
    INSERT OR IGNORE INTO rollup_pending_units
    SELECT sequence, owner_key FROM rollup_eligible_units
    WHERE OLD.state IN ('trimmed', 'mismatch')
      AND sequence = CAST(replace(OLD.unit_event_id, OLD.owner_key || '#', '') AS INTEGER)
      AND owner_key = OLD.owner_key AND owner_key || '#' || sequence = OLD.unit_event_id;
    DELETE FROM rollup_pending_units
    WHERE NEW.state IN ('trimmed', 'mismatch')
      AND sequence = CAST(replace(NEW.unit_event_id, NEW.owner_key || '#', '') AS INTEGER)
      AND owner_key = NEW.owner_key AND owner_key || '#' || sequence = NEW.unit_event_id;
END;
