//! What the driver asks the catalog. Every column of a result has a type the client library knows by
//! itself.

use crate::server::Family;

pub const SCHEMAS: &str = "\
SELECT n.nspname::text, pg_get_userbyid(n.nspowner)::text, d.description
FROM pg_namespace n
LEFT JOIN pg_description d
  ON d.objoid = n.oid AND d.classoid = 'pg_namespace'::regclass AND d.objsubid = 0
WHERE n.nspname <> 'information_schema' AND n.nspname !~ '^(pg_|crdb_internal$|_?timescaledb_)'
ORDER BY n.nspname";

pub const SCHEMA_OBJECTS: &str = "\
WITH ns AS (SELECT oid FROM pg_namespace WHERE nspname = $1),
extension_member AS (
  SELECT classid, objid FROM pg_depend
  WHERE deptype = 'e' AND classid IN ('pg_proc'::regclass, 'pg_type'::regclass)
)
SELECT c.relname::text AS name, 'r' || c.relkind::text, NULL::text AS arguments,
  CASE WHEN c.relkind IN ('r', 'p', 'f', 'm') AND c.reltuples >= 0 THEN c.reltuples::bigint END,
  d.description
FROM pg_class c
LEFT JOIN pg_description d
  ON d.objoid = c.oid AND d.classoid = 'pg_class'::regclass AND d.objsubid = 0
WHERE c.relnamespace = (SELECT oid FROM ns) AND c.relkind IN ('r', 'p', 'f', 'v', 'm', 'S')
UNION ALL
SELECT p.proname::text, 'p' || p.prokind::text, pg_get_function_identity_arguments(p.oid), NULL,
  d.description
FROM pg_proc p
LEFT JOIN pg_description d
  ON d.objoid = p.oid AND d.classoid = 'pg_proc'::regclass AND d.objsubid = 0
WHERE p.pronamespace = (SELECT oid FROM ns) AND p.prokind IN ('f', 'p')
  AND NOT EXISTS (
    SELECT 1 FROM extension_member e WHERE e.classid = 'pg_proc'::regclass AND e.objid = p.oid
  )
UNION ALL
SELECT t.typname::text, 't' || t.typtype::text, NULL, NULL, d.description
FROM pg_type t
LEFT JOIN pg_description d
  ON d.objoid = t.oid AND d.classoid = 'pg_type'::regclass AND d.objsubid = 0
WHERE t.typnamespace = (SELECT oid FROM ns)
  AND (t.typtype IN ('e', 'd')
    OR (t.typtype = 'c' AND (SELECT r.relkind FROM pg_class r WHERE r.oid = t.typrelid) = 'c'))
  AND NOT EXISTS (
    SELECT 1 FROM extension_member e WHERE e.classid = 'pg_type'::regclass AND e.objid = t.oid
  )
UNION ALL
SELECT x.extname::text, 'x', NULL, NULL, d.description
FROM pg_extension x
LEFT JOIN pg_description d
  ON d.objoid = x.oid AND d.classoid = 'pg_extension'::regclass AND d.objsubid = 0
WHERE x.extnamespace = (SELECT oid FROM ns)
ORDER BY name, arguments";

/// CockroachDB has no function for the size of a table.
pub fn table(family: Family) -> String {
    let size = match family {
        Family::Cockroach => "NULL::bigint",
        _ => "pg_total_relation_size(c.oid)",
    };
    TABLE.replace("{size}", size)
}

const TABLE: &str = "\
SELECT c.oid, c.relkind::text,
  CASE WHEN c.relkind IN ('r', 'p', 'f', 'm') AND c.reltuples >= 0 THEN c.reltuples::bigint END,
  CASE WHEN c.relkind IN ('r', 'm') THEN {size} END,
  d.description, pg_get_userbyid(c.relowner)::text,
  CASE WHEN version() LIKE 'PostgreSQL%' THEN pg_has_role(c.relowner, 'USAGE') END,
  EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'timescaledb')
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_description d
  ON d.objoid = c.oid AND d.classoid = 'pg_class'::regclass AND d.objsubid = 0
WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'f', 'v', 'm')";

pub const PARTS: &str = "\
WITH RECURSIVE part(oid) AS (
  SELECT inhrelid FROM pg_inherits WHERE inhparent = $1
  UNION
  SELECT i.inhrelid FROM pg_inherits i JOIN part ON i.inhparent = part.oid
)
SELECT n.nspname::text, c.relname::text, c.relkind::text
FROM part
JOIN pg_class c ON c.oid = part.oid
JOIN pg_namespace n ON n.oid = c.relnamespace
ORDER BY n.nspname, c.relname";

pub const PARTITION_OF: &str = "\
SELECT n.nspname::text, c.relname::text
FROM pg_partition_ancestors($1::oid) a
JOIN pg_class c ON c.oid = a.relid
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.oid <> $1::oid
ORDER BY n.nspname, c.relname";

pub const HYPERTABLE: &str = "\
SELECT 1 FROM timescaledb_information.hypertables
WHERE hypertable_schema = $1 AND hypertable_name = $2";

pub const HIDDEN_COLUMNS: &str = "\
SELECT attname::text FROM pg_attribute WHERE attrelid = $1 AND attnum > 0 AND attishidden";

/// CockroachDB marks the columns `SELECT *` leaves out.
pub fn columns(family: Family) -> String {
    let shown = match family {
        Family::Cockroach => "AND NOT a.attishidden",
        _ => "",
    };
    COLUMNS.replace("{shown}", shown)
}

const COLUMNS: &str = "\
SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), a.attnotnull,
  pg_get_expr(ad.adbin, ad.adrelid, true), a.attidentity::text, a.attgenerated::text,
  d.description, b.oid, b.typcategory::text,
  ARRAY(
    SELECT e.enumlabel::text FROM pg_enum e
    WHERE e.enumtypid = b.oid ORDER BY e.enumsortorder
  ),
  (
    SELECT EXISTS (
      SELECT 1 FROM pg_opclass o JOIN pg_am m ON m.oid = o.opcmethod
      WHERE m.amname = 'btree' AND o.opcdefault AND (
        o.opcintype = e.oid
        OR o.opcintype = CASE e.typtype
          WHEN 'e' THEN 'anyenum'::regtype::oid
          WHEN 'r' THEN 'anyrange'::regtype::oid
          WHEN 'm' THEN 'anymultirange'::regtype::oid
        END
        OR EXISTS (
          SELECT 1 FROM pg_cast c
          WHERE c.castsource = e.oid AND c.casttarget = o.opcintype
            AND c.castmethod = 'b' AND c.castcontext = 'i'
        )
      )
    )
    FROM pg_type e
    WHERE e.oid = CASE WHEN b.typcategory = 'A' AND b.typelem <> 0 THEN b.typelem ELSE b.oid END
  ),
  a.attnum::int4
FROM pg_attribute a
JOIN pg_type t ON t.oid = a.atttypid
CROSS JOIN LATERAL (
  WITH RECURSIVE chain(oid, typtype, typbasetype, depth) AS (
    SELECT t.oid, t.typtype, t.typbasetype, 0
    UNION ALL
    SELECT up.oid, up.typtype, up.typbasetype, chain.depth + 1
    FROM pg_type up JOIN chain ON up.oid = chain.typbasetype
    WHERE chain.typtype = 'd'
  )
  SELECT chain.oid FROM chain ORDER BY chain.depth DESC LIMIT 1
) base
JOIN pg_type b ON b.oid = base.oid
LEFT JOIN pg_attrdef ad ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum
LEFT JOIN pg_description d
  ON d.objoid = a.attrelid AND d.classoid = 'pg_class'::regclass AND d.objsubid = a.attnum
WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped {shown}
ORDER BY a.attnum";

/// Only a key that a valid index over every row holds is one: CockroachDB also lists the partial ones,
/// and those no index checks.
pub const CONSTRAINTS: &str = "\
WITH RECURSIVE part(oid) AS (
  SELECT $1::oid
  UNION
  SELECT i.inhrelid FROM pg_inherits i JOIN part ON i.inhparent = part.oid
), related AS (
  SELECT con.oid,
    con.conrelid = $1 AND con.contype IN ('p', 'u', 'f', 'c') AND NOT EXISTS (
      SELECT 1 FROM pg_constraint parent
      WHERE parent.oid = con.conparentid AND parent.conrelid = con.conrelid
    ) AS outgoing,
    con.confrelid IN (SELECT oid FROM part) AND con.contype = 'f' AND NOT EXISTS (
      SELECT 1 FROM pg_constraint parent
      WHERE parent.oid = con.conparentid AND parent.confrelid IN (SELECT oid FROM part)
    ) AS incoming
  FROM pg_constraint con
  WHERE con.conrelid = $1 OR con.confrelid IN (SELECT oid FROM part)
)
SELECT con.conname::text, con.contype::text, r.outgoing, r.incoming,
  sn.nspname::text, sc.relname::text,
  ARRAY(
    SELECT a.attname::text FROM unnest(con.conkey) WITH ORDINALITY AS k(num, ord)
    JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.num ORDER BY k.ord
  ),
  fn.nspname::text, fc.relname::text,
  ARRAY(
    SELECT a.attname::text FROM unnest(con.confkey) WITH ORDINALITY AS k(num, ord)
    JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.num ORDER BY k.ord
  ),
  con.confupdtype::text, con.confdeltype::text, pg_get_constraintdef(con.oid, true)
FROM related r
JOIN pg_constraint con ON con.oid = r.oid
JOIN pg_class sc ON sc.oid = con.conrelid
JOIN pg_namespace sn ON sn.oid = sc.relnamespace
LEFT JOIN pg_class fc ON fc.oid = con.confrelid
LEFT JOIN pg_namespace fn ON fn.oid = fc.relnamespace
WHERE (r.outgoing OR r.incoming) AND (con.contype NOT IN ('p', 'u') OR EXISTS (
  SELECT 1 FROM pg_index i WHERE i.indexrelid = con.conindid AND i.indisvalid AND i.indpred IS NULL
))
ORDER BY con.conname, sn.nspname, sc.relname, fn.nspname, fc.relname";

pub const INDEXES: &str = "\
SELECT ic.relname::text, i.indisunique, i.indisprimary, am.amname::text,
  ARRAY(
    SELECT CASE WHEN i.indkey[k.n - 1] = 0 THEN pg_get_indexdef(i.indexrelid, k.n, true)
      ELSE (SELECT a.attname::text FROM pg_attribute a
            WHERE a.attrelid = i.indrelid AND a.attnum = i.indkey[k.n - 1]) END
    FROM generate_series(1, i.indnkeyatts::int) AS k(n) ORDER BY k.n
  ),
  pg_get_expr(i.indpred, i.indrelid, true), pg_get_indexdef(i.indexrelid), i.indisvalid
FROM pg_index i
JOIN pg_class ic ON ic.oid = i.indexrelid
JOIN pg_am am ON am.oid = ic.relam
WHERE i.indrelid = $1
ORDER BY ic.relname";

pub const TRIGGERS: &str = "\
SELECT t.tgname::text, t.tgtype::int, t.tgenabled::text, pn.nspname::text, p.proname::text,
  pg_get_triggerdef(t.oid, true)
FROM pg_trigger t
JOIN pg_proc p ON p.oid = t.tgfoid
JOIN pg_namespace pn ON pn.oid = p.pronamespace
WHERE t.tgrelid = $1 AND NOT t.tgisinternal
ORDER BY t.tgname";

pub const VIEW_DEFINITION: &str = "\
SELECT c.relkind::text, pg_get_viewdef(c.oid, true)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('v', 'm')";

pub const ROUTINE_DEFINITION: &str = "\
SELECT pg_get_functiondef(p.oid)
FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
WHERE n.nspname = $1 AND p.proname = $2 AND pg_get_function_identity_arguments(p.oid) = $3";
