-- Every death with the recorded cause, deployment and the last damage
-- observed on that tick. A suicide or collapse can follow an unrelated hit.
WITH deaths AS (
  SELECT e.*, i.unit_type_id, i.original_team_id, i.formation_id AS original_formation_id,
         coalesce((SELECT h.new_team_id FROM ev_unit_team_changed h
                   WHERE h.tick = e.tick AND h.ordinal < e.ordinal AND h.object__id = e.object__id
                   ORDER BY h.ordinal DESC LIMIT 1),
                  u.team_id, r.team_id, i.original_team_id) AS team_id
  FROM ev_unit_died e
  JOIN identities_units i ON i.unit_id = e.object__id
  LEFT JOIN units u ON u.unit_id = e.object__id AND u.tick = e.tick - 1
  LEFT JOIN rebirths r ON r.unit_id = e.object__id AND r.tick = e.tick - 1
)
SELECT e.tick, e.ordinal, e.object__id AS unit_id, e.unit_type_id, e.team_id,
       CASE WHEN e.team_id = e.original_team_id THEN e.original_formation_id END AS formation_id,
       e.original_formation_id, l.placement, l.name,
       q32(e.position__x) AS x, q32(e.position__z) AS z,
       e.reason, e.source__kind, e.source__id, e.source_team_id,
       d.source__kind AS last_hit_kind, d.source__id AS last_hit_id,
       d.amount AS last_hit_amount
FROM deaths e
LEFT JOIN events d ON d.rowid = (
    SELECT h.rowid FROM events h
    WHERE h.tick = e.tick AND h.ordinal < e.ordinal AND h.type = 'damage'
      AND h.target__kind = 'unit' AND h.target__id = e.object__id
    ORDER BY h.ordinal DESC LIMIT 1)
LEFT JOIN layout_units l ON l.formation_id = e.original_formation_id
ORDER BY e.tick, e.ordinal
