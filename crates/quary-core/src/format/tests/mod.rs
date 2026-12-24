mod dialects;
mod guard;
mod keywords;
mod layout;
mod safety;
mod selection;
mod speed;

use super::{KeywordCase, Rewrite, rewrite};
use crate::split::Flavor;

const FORMAT: Rewrite = Rewrite::Format(KeywordCase::Upper);

fn whole(sql: &str, flavor: Flavor, how: Rewrite) -> Option<String> {
    rewrite(sql, flavor, 0..sql.len(), how)
}

fn assert_rewrites(flavor: Flavor, how: Rewrite, sql: &str, expected: &str) {
    let new = whole(sql, flavor, how).unwrap_or_else(|| sql.to_owned());
    assert_eq!(new, expected, "{flavor:?} {how:?}: {sql:?}");
    assert_eq!(whole(&new, flavor, how), None, "{flavor:?} {how:?} again: {new:?}");
}

fn assert_format(flavor: Flavor, sql: &str, expected: &str) {
    assert_rewrites(flavor, FORMAT, sql, expected);
}

fn assert_minified(flavor: Flavor, sql: &str, expected: &str) {
    assert_rewrites(flavor, Rewrite::Minify, sql, expected);
}
