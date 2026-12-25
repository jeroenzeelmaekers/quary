//! Puts the columns of a `CREATE TABLE` in another order, each with its own comments.

use std::ops::Range;

use crate::ddl::Text;

use super::parse;

/// A column and the text around it.
struct Item<'a> {
    name: String,
    /// What stands before it: its comments on the lines above, or only the space.
    lead: String,
    sql: &'a str,
    /// The comments behind it.
    tail: String,
}

/// `create` with its columns in the order of `names`, which has each of them once. `None` when that
/// cannot be done.
pub fn arranged(create: &str, names: &[&str]) -> Option<String> {
    let text = Text::of(create);
    let table = parse::table(&text).ok()?;
    let token = |at: usize| text.tokens.get(at).map(|token| token.range.clone());
    let first = table.columns.first()?.tokens.start;
    let mut start = token(first.checked_sub(1)?)?.end;
    let before = create.get(start..token(first)?.start)?;
    let of_the_table = comments_of_the_line(before, false);
    start += of_the_table;
    let mut lead = before.get(of_the_table..)?.to_owned();
    let mut items = Vec::new();
    let mut end = start;
    let mut more_follows = false;
    for column in &table.columns {
        let next = column.tokens.end;
        let close = token(next)?;
        let sql = text.slice(column.tokens.clone());
        let behind = create.get(token(next.checked_sub(1)?)?.end..close.start)?;
        more_follows = text.is_symbol(next, ",");
        let (tail, rest) = if more_follows {
            end = token(next + 1)?.start;
            behind_a_column(behind, create.get(close.end..end)?)
        } else {
            end = close.start;
            let (tail, rest) = behind.split_at_checked(comments_of_the_line(behind, true))?;
            (tail.to_owned(), rest.to_owned())
        };
        items.push(Item {
            name: column.name.clone(),
            lead: std::mem::replace(&mut lead, rest),
            sql,
            tail,
        });
    }
    if names.len() != items.len() {
        return None;
    }
    let mut arranged = create.get(..start)?.to_owned();
    let mut last_tail = before.get(..of_the_table)?;
    for (at, (name, slot)) in names.iter().zip(&items).enumerate() {
        let item = items.iter().find(|item| item.name == *name)?;
        let lead = match comments(&slot.lead).first() {
            _ if !comments(&item.lead).is_empty() => item.lead.as_str(),
            Some(comment) => slot.lead.get(..comment.start)?,
            None => slot.lead.as_str(),
        };
        follow(&mut arranged, last_tail, lead);
        arranged.push_str(item.sql);
        if more_follows || at + 1 < items.len() {
            arranged.push(',');
        }
        arranged.push_str(&item.tail);
        last_tail = &item.tail;
    }
    follow(&mut arranged, last_tail, &lead);
    arranged.push_str(create.get(end..)?);
    Some(arranged)
}

/// Adds `next` behind `tail`, on a new line when that ends in a comment that would hide it.
fn follow(sql: &mut String, tail: &str, next: &str) {
    let last = comments(tail).pop();
    let is_open = last.is_some_and(|comment| tail[comment].starts_with("--"));
    if is_open && !next.trim_start_matches([' ', '\t', '\r']).starts_with('\n') {
        sql.push('\n');
    }
    sql.push_str(next);
}

/// Divides what stands before and after a column's comma into the comments of that column and what
/// belongs to the next item.
fn behind_a_column(before: &str, after: &str) -> (String, String) {
    let own = comments(before).last().map_or(0, |comment| comment.end);
    let (tail, space) = before.split_at(own);
    let (more, rest) = after.split_at(comments_of_the_line(after, false));
    (format!("{tail}{more}"), format!("{space}{rest}"))
}

/// Where the comments end that stand on the line `space` starts on, 0 when something else follows them
/// on that line. The end of `space` is the end of a line when `ends_line`.
fn comments_of_the_line(space: &str, ends_line: bool) -> usize {
    let mut end = 0;
    for comment in comments(space) {
        if space[end..comment.start].contains('\n') {
            return end;
        }
        end = comment.end;
    }
    if ends_line || space[end..].contains('\n') {
        end
    } else {
        0
    }
}

/// The comments in `space`, which holds nothing else but white space.
fn comments(space: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(skipped) = space[at..].find(|c: char| !c.is_whitespace()) {
        let start = at + skipped;
        let rest = &space[start..];
        let length = if rest.starts_with("--") {
            rest.find('\n')
        } else {
            rest.get(2..).and_then(|inside| inside.find("*/")).map(|end| end + 4)
        };
        at = start + length.unwrap_or(rest.len());
        found.push(start..at);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(columns: &str, names: &[&str]) -> String {
        let create = format!("CREATE TABLE t({columns}) STRICT");
        let arranged = arranged(&create, names).unwrap_or_else(|| panic!("not arranged: {create}"));
        let inside = arranged
            .strip_prefix("CREATE TABLE t(")
            .and_then(|rest| rest.strip_suffix(") STRICT"));
        inside.unwrap_or(&arranged).to_owned()
    }

    #[test]
    fn columns_change_places_with_everything_about_them() {
        assert_eq!(
            moved(
                "a int, b text DEFAULT ('x, y') COLLATE nocase, c CHECK (c > 0)",
                &["c", "a", "b"]
            ),
            "c CHECK (c > 0), a int, b text DEFAULT ('x, y') COLLATE nocase"
        );
        assert_eq!(moved("a, \"b c\", UNIQUE (a)", &["b c", "a"]), "\"b c\", a, UNIQUE (a)");
        assert_eq!(moved("\n  a,\n  b\n", &["b", "a"]), "\n  b,\n  a\n");
    }

    #[test]
    fn a_comment_goes_with_the_column_it_is_about() {
        let columns = " -- of the table\n  a int, -- of a\n  /* of b,\n     too */\n  \
                       b text /* also of b */,\n  c -- of c\n";
        assert_eq!(
            moved(columns, &["c", "b", "a"]),
            " -- of the table\n  c, -- of c\n  /* of b,\n     too */\n  \
             b text, /* also of b */\n  a int -- of a\n"
        );
        assert_eq!(
            moved("a -- of a\n, b -- of b\n, c", &["b", "c", "a"]),
            "b, -- of b\n c,\n a -- of a\n"
        );
        assert_eq!(moved("a, /* of b */ b, c", &["b", "a", "c"]), " /* of b */ b, a, c");
    }

    #[test]
    fn a_comment_never_hides_what_comes_behind_it() {
        assert_eq!(
            moved("a, -- of a\n b, CHECK (b)", &["b", "a"]),
            "b,\n a, -- of a\n CHECK (b)"
        );
        assert_eq!(moved("a, -- of a\n b", &["b", "a"]), "b,\n a -- of a\n");
        assert_eq!(
            moved("-- of the table\n/* of a */ a, /* of b */ b", &["b", "a"]),
            "-- of the table\n /* of b */ b,\n/* of a */ a"
        );
        assert_eq!(moved("a, b, -- of b\n c", &["b", "c", "a"]), "b, -- of b\n c,\n a");
    }

    #[test]
    fn a_list_that_is_not_all_the_columns_is_not_an_order() {
        let create = "CREATE TABLE t(a, b)";
        assert_eq!(arranged(create, &["a"]), None);
        assert_eq!(arranged(create, &["a", "c"]), None);
    }
}
