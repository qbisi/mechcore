-- How far each unit moved on the ground plane, in metres, summed over every
-- tick it stood in, with its deployment and original side, farthest
-- first.
WITH steps AS (
  SELECT unit_id, tick,
         hypot(q32(position__x - lag(position__x) OVER w),
               q32(position__z - lag(position__z) OVER w)) AS step
  FROM units
  WINDOW w AS (PARTITION BY unit_id ORDER BY tick)
)
SELECT s.unit_id, i.original_team_id, i.formation_id AS original_formation_id, l.placement, l.name, i.unit_type_id,
       min(s.tick) AS first_tick, max(s.tick) AS last_tick,
       round(total(s.step), 3) AS distance
FROM steps s
JOIN identities_units i ON i.unit_id = s.unit_id
LEFT JOIN layout_units l ON l.formation_id = i.formation_id
GROUP BY s.unit_id
ORDER BY distance DESC, s.unit_id
