//! What it takes to create a table or view again, read the way `pg_dump` reads it: under
//! [`portable`], so that the server qualifies every name outside `pg_catalog` in the text it
//! writes and writes values the same whatever the session's formats are.

use postgres::Client;
use postgres::types::Type;

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    ColumnSource, ColumnValue, ConstraintSource, CreateSource, SequenceOptions, SequenceSource, TriggerFiring,
    TriggerSource, create_sql,
};

use crate::dialect::PgDialect;
use crate::server::Family;
use crate::session::describe;

use super::{HAS_TIMESCALE, decode, find_table, get, is_hypertable};

/// The settings the text is read under, for the transaction or savepoint they are set in: those that
/// change how the server writes a name or a constant. `TimeZone` and `lc_monetary` are left out on
/// purpose: a `timestamptz` is written with its offset, whatever the zone, and `pg_dump` leaves the
/// locale alone too, so a `money` constant can read differently on a server with another one.
const PORTABLE: &str = "SET LOCAL search_path = ''; SET LOCAL datestyle = 'ISO'; \
    SET LOCAL intervalstyle = 'postgres'; SET LOCAL extra_float_digits = 3; SET LOCAL bytea_output = 'hex'; \
    SET LOCAL standard_conforming_strings = on; SET LOCAL quote_all_identifiers = off";

/// CockroachDB does not know the setting that quotes every name, and never does it.
const COCKROACH_PORTABLE: &str = "SET LOCAL search_path = ''; SET LOCAL datestyle = 'ISO'; \
    SET LOCAL intervalstyle = 'postgres'; SET LOCAL extra_float_digits = 3; SET LOCAL bytea_output = 'hex'";

/// The statements that set [`PORTABLE`], as far as the server has it. Redshift writes its own names
/// in full.
pub fn portable(family: Family) -> &'static str {
    match family {
        Family::Cockroach => COCKROACH_PORTABLE,
        Family::Redshift => "",
        Family::Postgres | Family::Spread => PORTABLE,
    }
}

const RELATION: &str = "\
SELECT c.relpersistence = 'u', c.relispopulated,
  ARRAY(
    SELECT quote_ident(o.option_name) || '=' || quote_literal(o.option_value)
    FROM pg_options_to_table(c.reloptions) o
  ) || ARRAY(
    SELECT 'toast.' || quote_ident(o.option_name) || '=' || quote_literal(o.option_value)
    FROM pg_class kept, pg_options_to_table(kept.reloptions) o WHERE kept.oid = c.reltoastrelid
  ),
  obj_description(c.oid, 'pg_class'),
  CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid) END
FROM pg_class c WHERE c.oid = $1";

/// A column whose `NOT NULL` is listed as a constraint, for its name or a clause of its own, is
/// not `NOT NULL` here.
const COLUMNS: &str = "\
SELECT a.attname::text, format_type(a.atttypid, a.atttypmod),
  CASE WHEN a.attcollation <> 0 AND a.attcollation <> t.typcollation
    THEN quote_ident(cn.nspname) || '.' || quote_ident(co.collname) END,
  a.attnotnull AND NOT EXISTS (
    SELECT 1 FROM pg_constraint con
    WHERE con.conrelid = a.attrelid AND con.contype = 'n' AND a.attnum = ANY (con.conkey)
      AND (con.connoinherit OR NOT con.convalidated
        OR con.conname <> c.relname || '_' || a.attname || '_not_null')
  ),
  pg_get_expr(ad.adbin, ad.adrelid), a.attidentity::text, a.attgenerated::text,
  col_description(a.attrelid, a.attnum)
FROM pg_attribute a
JOIN pg_class c ON c.oid = a.attrelid
JOIN pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_collation co ON co.oid = a.attcollation
LEFT JOIN pg_namespace cn ON cn.oid = co.collnamespace
LEFT JOIN pg_attrdef ad ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum
WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
ORDER BY a.attnum";

/// The sequences the columns own: an identity's, with its name when it is not the one it would
/// get, and a `serial`'s.
const SEQUENCES: &str = "\
SELECT a.attname::text, d.deptype = 'i',
  CASE WHEN d.deptype = 'a' OR sn.oid <> c.relnamespace
      OR sc.relname <> c.relname || '_' || a.attname || '_seq'
    THEN quote_ident(sn.nspname) || '.' || quote_ident(sc.relname) END,
  format_type(s.seqtypid, NULL), s.seqstart, s.seqincrement, s.seqmin, s.seqmax, s.seqcache, s.seqcycle
FROM pg_depend d
JOIN pg_sequence s ON s.seqrelid = d.objid
JOIN pg_class sc ON sc.oid = s.seqrelid
JOIN pg_namespace sn ON sn.oid = sc.relnamespace
JOIN pg_class c ON c.oid = d.refobjid
JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
WHERE d.classid = 'pg_class'::regclass AND d.refclassid = 'pg_class'::regclass
  AND d.refobjid = $1 AND d.refobjsubid > 0 AND d.deptype IN ('i', 'a')
ORDER BY a.attnum, sc.relname";

/// The third column says whether the constraint only fits after the indexes: one that is not
/// valid, which `CREATE TABLE` would check, and a key to the table itself that rests on an index
/// instead of a constraint.
const CONSTRAINTS: &str = "\
SELECT con.conname::text, pg_get_constraintdef(con.oid),
  NOT con.convalidated OR (
    con.contype = 'f' AND con.confrelid = con.conrelid AND NOT EXISTS (
      SELECT 1 FROM pg_constraint key
      WHERE key.conrelid = con.conrelid AND key.conindid = con.conindid AND key.contype IN ('p', 'u')
    )
  )
FROM pg_constraint con
JOIN pg_class c ON c.oid = con.conrelid
WHERE con.conrelid = $1 AND (con.contype IN ('p', 'u', 'x', 'c', 'f') OR (
    con.contype = 'n' AND (con.connoinherit OR NOT con.convalidated OR con.conname <> c.relname || '_' || (
      SELECT a.attname FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum = con.conkey[1]
    ) || '_not_null')
  ))
  AND NOT EXISTS (
    SELECT 1 FROM pg_constraint parent
    WHERE parent.oid = con.conparentid AND parent.conrelid = con.conrelid
  )
ORDER BY strpos('npuxcf', con.contype::text), con.conname";

/// The indexes that no constraint makes. An invalid one enforces nothing, so [`LEFT_OUT`] names it.
const INDEXES: &str = "\
SELECT pg_get_indexdef(i.indexrelid)
FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
WHERE i.indrelid = $1 AND i.indisvalid AND NOT EXISTS (
  SELECT 1 FROM pg_constraint con
  WHERE con.conrelid = i.indrelid AND con.conindid = i.indexrelid AND con.contype IN ('p', 'u', 'x')
)
ORDER BY ic.relname";

const TRIGGERS: &str = "\
SELECT t.tgname::text, t.tgenabled::text, pg_get_triggerdef(t.oid)
FROM pg_trigger t WHERE t.tgrelid = $1 AND NOT t.tgisinternal
ORDER BY t.tgname";

/// What the other queries do not read, in words that follow "not included".
const LEFT_OUT: &str = "\
SELECT note.words
FROM pg_class c
CROSS JOIN LATERAL (VALUES
  (1, CASE WHEN pg_get_userbyid(c.relowner) <> current_user
    THEN 'its owner: ' || quote_ident(pg_get_userbyid(c.relowner)) END),
  (2, CASE WHEN c.relacl IS NOT NULL OR EXISTS (
      SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attacl IS NOT NULL
    ) THEN 'its grants' END),
  (3, CASE WHEN c.relpersistence = 't' THEN 'that it is temporary' END),
  (4, (
    SELECT CASE WHEN c.relispartition THEN 'that it is a partition of ' ELSE 'that it inherits from ' END
      || string_agg(quote_ident(n.nspname) || '.' || quote_ident(p.relname), ', ' ORDER BY i.inhseqno)
    FROM pg_inherits i
    JOIN pg_class p ON p.oid = i.inhparent
    JOIN pg_namespace n ON n.oid = p.relnamespace
    WHERE i.inhrelid = c.oid
  )),
  (5, CASE WHEN c.reloftype <> 0 THEN 'the type it is made from: ' || format_type(c.reloftype, NULL) END),
  (6, CASE WHEN c.relrowsecurity OR c.relforcerowsecurity THEN 'row-level security' END),
  (7, (
    SELECT 'policies: ' || string_agg(quote_ident(p.polname), ', ' ORDER BY p.polname)
    FROM pg_policy p WHERE p.polrelid = c.oid
  )),
  (8, (
    SELECT 'rules: ' || string_agg(quote_ident(r.rulename), ', ' ORDER BY r.rulename)
    FROM pg_rewrite r WHERE r.ev_class = c.oid AND r.rulename <> '_RETURN'
  )),
  (9, (
    SELECT 'defaults of the view''s columns: ' || string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum)
    FROM pg_attrdef ad JOIN pg_attribute a ON a.attrelid = ad.adrelid AND a.attnum = ad.adnum
    WHERE ad.adrelid = c.oid AND c.relkind = 'v'
  )),
  (10, (
    SELECT 'invalid indexes: ' || string_agg(quote_ident(ic.relname), ', ' ORDER BY ic.relname)
    FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
    WHERE i.indrelid = c.oid AND NOT i.indisvalid AND NOT EXISTS (
      SELECT 1 FROM pg_constraint con
      WHERE con.conrelid = c.oid AND con.conindid = i.indexrelid AND con.contype IN ('p', 'u', 'x')
    )
  )),
  (11, (
    SELECT 'storage parameters of indexes: ' || string_agg(quote_ident(ic.relname), ', ' ORDER BY ic.relname)
    FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
    WHERE i.indrelid = c.oid AND ic.reloptions IS NOT NULL AND EXISTS (
      SELECT 1 FROM pg_constraint con
      WHERE con.conrelid = c.oid AND con.conindid = i.indexrelid AND con.contype IN ('p', 'u', 'x')
    )
  )),
  (12, (
    SELECT 'the index it is clustered on: ' || quote_ident(ic.relname)
    FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
    WHERE i.indrelid = c.oid AND i.indisclustered
  )),
  (13, (
    SELECT 'tablespaces: ' || string_agg(DISTINCT quote_ident(s.spcname), ', ')
    FROM pg_tablespace s
    WHERE s.oid = c.reltablespace OR s.oid IN (
      SELECT ic.reltablespace FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid
      WHERE i.indrelid = c.oid
    )
  )),
  (14, (
    SELECT 'its access method: ' || quote_ident(am.amname)
    FROM pg_am am WHERE am.oid = c.relam AND am.amname <> 'heap'
  )),
  (15, (
    SELECT 'storage and statistics settings of columns: '
      || string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum)
    FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid
    WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped AND c.relkind <> 'v' AND (
      a.attstorage <> t.typstorage OR a.attcompression <> '' OR coalesce(a.attstattarget, -1) >= 0
      OR EXISTS (SELECT 1 FROM pg_options_to_table(a.attoptions) o WHERE starts_with(o.option_name, 'n_distinct'))
    )
  )),
  (16, (
    SELECT 'statistics targets of indexes: ' || string_agg(DISTINCT quote_ident(ic.relname), ', ')
    FROM pg_index i
    JOIN pg_class ic ON ic.oid = i.indexrelid
    JOIN pg_attribute a ON a.attrelid = ic.oid
    WHERE i.indrelid = c.oid AND coalesce(a.attstattarget, -1) >= 0 AND a.attnum > 0
  )),
  (17, (
    SELECT 'extended statistics: ' || string_agg(quote_ident(s.stxname), ', ' ORDER BY s.stxname)
    FROM pg_statistic_ext s WHERE s.stxrelid = c.oid
  )),
  (18, CASE WHEN c.relkind = 'r' AND c.relreplident <> 'd' THEN 'its replica identity' END),
  (19, (
    SELECT 'publications: ' || string_agg(quote_ident(p.pubname), ', ' ORDER BY p.pubname)
    FROM pg_publication_rel r JOIN pg_publication p ON p.oid = r.prpubid WHERE r.prrelid = c.oid
  )),
  (20, CASE WHEN EXISTS (
      SELECT 1 FROM pg_trigger t WHERE t.tgrelid = c.oid AND t.tgisinternal AND t.tgenabled <> 'O'
    ) THEN 'foreign key checks that are switched off' END),
  (21, (
    SELECT 'sequences its defaults read: '
      || string_agg(DISTINCT quote_ident(n.nspname) || '.' || quote_ident(s.relname), ', ')
    FROM pg_attrdef ad
    JOIN pg_depend d ON d.classid = 'pg_attrdef'::regclass AND d.objid = ad.oid
      AND d.refclassid = 'pg_class'::regclass
    JOIN pg_class s ON s.oid = d.refobjid AND s.relkind = 'S'
    JOIN pg_namespace n ON n.oid = s.relnamespace
    WHERE ad.adrelid = c.oid AND NOT EXISTS (
      SELECT 1 FROM pg_depend own
      WHERE own.classid = 'pg_class'::regclass AND own.objid = s.oid AND own.deptype IN ('a', 'i')
        AND own.refclassid = 'pg_class'::regclass AND own.refobjid = c.oid
    )
  )),
  (22, (
    SELECT 'whether sequences are logged: ' || string_agg(quote_ident(s.relname), ', ' ORDER BY s.relname)
    FROM pg_depend own JOIN pg_class s ON s.oid = own.objid AND s.relkind = 'S'
    WHERE own.classid = 'pg_class'::regclass AND own.deptype IN ('a', 'i')
      AND own.refclassid = 'pg_class'::regclass AND own.refobjid = c.oid
      AND s.relpersistence <> c.relpersistence
  )),
  (23, (
    SELECT 'grants on sequences: ' || string_agg(quote_ident(s.relname), ', ' ORDER BY s.relname)
    FROM pg_depend own JOIN pg_class s ON s.oid = own.objid AND s.relkind = 'S'
    WHERE own.classid = 'pg_class'::regclass AND own.deptype IN ('a', 'i')
      AND own.refclassid = 'pg_class'::regclass AND own.refobjid = c.oid
      AND s.relacl IS NOT NULL
  )),
  (24, (
    SELECT 'comments on sequences: ' || string_agg(quote_ident(s.relname), ', ' ORDER BY s.relname)
    FROM pg_depend own JOIN pg_class s ON s.oid = own.objid AND s.relkind = 'S'
    WHERE own.classid = 'pg_class'::regclass AND own.deptype IN ('a', 'i')
      AND own.refclassid = 'pg_class'::regclass AND own.refobjid = c.oid
      AND obj_description(s.oid, 'pg_class') IS NOT NULL
  )),
  (25, CASE WHEN EXISTS (
      SELECT 1 FROM pg_description d WHERE d.objsubid = 0 AND (
        (d.classoid = 'pg_constraint'::regclass
          AND d.objoid IN (SELECT con.oid FROM pg_constraint con WHERE con.conrelid = c.oid))
        OR (d.classoid = 'pg_class'::regclass
          AND d.objoid IN (SELECT i.indexrelid FROM pg_index i WHERE i.indrelid = c.oid))
        OR (d.classoid = 'pg_trigger'::regclass
          AND d.objoid IN (SELECT t.oid FROM pg_trigger t WHERE t.tgrelid = c.oid))
      )
    ) THEN 'comments on its constraints, indexes and triggers' END),
  (26, CASE WHEN EXISTS (
      SELECT 1 FROM pg_seclabel l WHERE l.classoid = 'pg_class'::regclass AND l.objoid = c.oid
    ) THEN 'its security labels' END),
  (27, (
    SELECT 'that it belongs to an extension: ' || quote_ident(x.extname)
    FROM pg_depend d JOIN pg_extension x ON x.oid = d.refobjid
    WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e'
      AND d.refclassid = 'pg_extension'::regclass
  ))
) AS note(place, words)
WHERE c.oid = $1 AND note.words IS NOT NULL
ORDER BY note.place";

/// The statements that create the table or view called `object` again, as the kind it has now: it
/// can have been replaced since it was listed. The caller has set [`portable`].
pub fn create_statement(client: &mut Client, family: Family, object: &ObjectRef) -> Result<String, DbError> {
    let found = find_table(client, family, object)?;
    let kind = match get::<String>(&found, 1)?.as_str() {
        "r" => ObjectKind::Table,
        "v" => ObjectKind::View,
        "m" => ObjectKind::MaterializedView,
        "p" => return Err(not_written(object, "a partitioned table")),
        _ => return Err(not_written(object, "a foreign table")),
    };
    let mut source = source(client, get(&found, 0)?)?;
    if get(&found, HAS_TIMESCALE)? && is_hypertable(client, object)? {
        source
            .left_out
            .push("that TimescaleDB keeps it in chunks, as a hypertable".to_owned());
    }
    Ok(create_sql(object, kind, &source, &PgDialect))
}

fn not_written(object: &ObjectRef, what: &str) -> DbError {
    DbError::new(format!(
        "{} is {what}, whose CREATE statement Quary cannot write",
        PgDialect.qualified(object)
    ))
}

fn source(client: &mut Client, oid: u32) -> Result<CreateSource, DbError> {
    let relation = client
        .query_typed_one(RELATION, &[(&oid, Type::OID)])
        .map_err(describe)?;
    let (sequences, identities) = sequences(client, oid)?;
    Ok(CreateSource {
        unlogged: get(&relation, 0)?,
        populated: get(&relation, 1)?,
        options: get(&relation, 2)?,
        comment: get(&relation, 3)?,
        query: get(&relation, 4)?,
        columns: columns(client, oid, &identities)?,
        sequences,
        constraints: read(client, CONSTRAINTS, oid, |row| {
            Ok(ConstraintSource {
                name: get(row, 0)?,
                definition: get(row, 1)?,
                after_indexes: get(row, 2)?,
            })
        })?,
        indexes: read(client, INDEXES, oid, |row| get(row, 0))?,
        triggers: read(client, TRIGGERS, oid, |row| {
            Ok(TriggerSource {
                name: get(row, 0)?,
                firing: match get::<String>(row, 1)?.as_str() {
                    "D" => TriggerFiring::Disabled,
                    "R" => TriggerFiring::Replica,
                    "A" => TriggerFiring::Always,
                    _ => TriggerFiring::Origin,
                },
                definition: get(row, 2)?,
            })
        })?,
        left_out: read(client, LEFT_OUT, oid, |row| get(row, 0))?,
    })
}

fn read<T>(
    client: &mut Client,
    query: &str,
    oid: u32,
    decode: impl Fn(&postgres::Row) -> Result<T, DbError>,
) -> Result<Vec<T>, DbError> {
    client
        .query_typed(query, &[(&oid, Type::OID)])
        .map_err(describe)?
        .iter()
        .map(decode)
        .collect()
}

/// The sequences the columns own, then those behind their identities.
fn sequences(client: &mut Client, oid: u32) -> Result<(Vec<SequenceSource>, Vec<SequenceSource>), DbError> {
    let owned = read(client, SEQUENCES, oid, |row| {
        let identity: bool = get(row, 1)?;
        let sequence = SequenceSource {
            column: get(row, 0)?,
            name: get(row, 2)?,
            options: SequenceOptions {
                type_name: get(row, 3)?,
                start: get(row, 4)?,
                increment: get(row, 5)?,
                min: get(row, 6)?,
                max: get(row, 7)?,
                cache: get(row, 8)?,
                cycle: get(row, 9)?,
            },
        };
        Ok((identity, sequence))
    })?;
    let (identities, serials): (Vec<_>, Vec<_>) = owned.into_iter().partition(|(identity, _)| *identity);
    let bare = |tagged: Vec<(bool, SequenceSource)>| tagged.into_iter().map(|(_, sequence)| sequence).collect();
    Ok((bare(serials), bare(identities)))
}

fn columns(client: &mut Client, oid: u32, identities: &[SequenceSource]) -> Result<Vec<ColumnSource>, DbError> {
    read(client, COLUMNS, oid, |row| {
        let name: String = get(row, 0)?;
        let expression: Option<String> = get(row, 4)?;
        let value = if let Some(generated) = decode::generated(&get::<String>(row, 6)?, expression.as_deref()) {
            ColumnValue::Generated(generated)
        } else if let Some(identity) = decode::identity(&get::<String>(row, 5)?) {
            let sequence = identities.iter().find(|sequence| sequence.column == name);
            ColumnValue::Identity(identity, sequence.cloned())
        } else {
            expression.map_or(ColumnValue::Given, ColumnValue::Default)
        };
        Ok(ColumnSource {
            name,
            type_name: get(row, 1)?,
            collation: get(row, 2)?,
            not_null: get(row, 3)?,
            value,
            comment: get(row, 7)?,
        })
    })
}
