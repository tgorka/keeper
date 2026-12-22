//! The functions of the language, in one table: what the evaluator runs is
//! what [`functions`] lists, and nothing else.

use crate::procedures::DATABASE;

/// A word of the language a query can call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word {
    pub name: &'static str,
    /// `toLower(text)`; what may be left out stands in square brackets.
    pub signature: &'static str,
    pub summary: &'static str,
    /// `scalar`, `aggregate`, `list` or `procedure`.
    pub class: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Func {
    Id,
    Labels,
    Type,
    Properties,
    Keys,
    StartNode,
    EndNode,
    Nodes,
    Relationships,
    Length,
    Size,
    Head,
    Last,
    Tail,
    Reverse,
    Range,
    IsEmpty,
    Coalesce,
    Exists,
    ToLower,
    ToUpper,
    Trim,
    LTrim,
    RTrim,
    Replace,
    Split,
    Substring,
    Left,
    Right,
    ToText,
    ToInteger,
    ToFloat,
    ToBoolean,
    Abs,
    Ceil,
    Floor,
    Round,
    Sign,
    Sqrt,
    Exp,
    Log,
    Log10,
    Pi,
    E,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Rand,
    Date,
    DateTime,
    Timestamp,
    Duration,
    Between,
    InDays,
    Aggregate(Agg),
    /// Written with words of its own (`all(x IN list WHERE …)`): the parser
    /// reads it.
    Written,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agg {
    Count,
    Collect,
    Sum,
    Avg,
    Min,
    Max,
    StDev,
    StDevP,
    PercentileCont,
    PercentileDisc,
}

pub(crate) struct Entry {
    pub func: Func,
    pub word: Word,
    pub least: usize,
    pub most: usize,
}

const MANY: usize = usize::MAX;

macro_rules! table {
    ($($func:expr, $class:literal, $signature:literal, $least:expr, $most:expr, $summary:literal;)*) => {
        &[$(Entry {
            func: $func,
            word: Word {
                name: before_bracket($signature),
                signature: $signature,
                summary: $summary,
                class: $class,
            },
            least: $least,
            most: $most,
        }),*]
    };
}

/// A signature's name: what stands before its bracket.
const fn before_bracket(signature: &'static str) -> &'static str {
    let bytes = signature.as_bytes();
    let mut at = 0;
    while at < bytes.len() && bytes[at] != b'(' {
        at += 1;
    }
    match signature.split_at_checked(at) {
        Some((name, _)) => name,
        None => signature,
    }
}

pub(crate) const TABLE: &[Entry] = table![
    Func::Aggregate(Agg::Count), "aggregate", "count(value)", 1, 1, "How many there are; `count(*)` counts rows, `count(DISTINCT value)` different values.";
    Func::Aggregate(Agg::Collect), "aggregate", "collect(value)", 1, 1, "All the values of a group in one list.";
    Func::Aggregate(Agg::Sum), "aggregate", "sum(number)", 1, 1, "The numbers of a group added up.";
    Func::Aggregate(Agg::Avg), "aggregate", "avg(number)", 1, 1, "The mean of a group's numbers.";
    Func::Aggregate(Agg::Min), "aggregate", "min(value)", 1, 1, "The first of a group's values in order.";
    Func::Aggregate(Agg::Max), "aggregate", "max(value)", 1, 1, "The last of a group's values in order.";
    Func::Aggregate(Agg::StDev), "aggregate", "stDev(number)", 1, 1, "How far a sample's numbers spread about their mean.";
    Func::Aggregate(Agg::StDevP), "aggregate", "stDevP(number)", 1, 1, "How far a whole group's numbers spread about their mean.";
    Func::Aggregate(Agg::PercentileCont), "aggregate", "percentileCont(number, share)", 2, 2, "The number below which a share (0 to 1) of the group lies, between two where needed.";
    Func::Aggregate(Agg::PercentileDisc), "aggregate", "percentileDisc(number, share)", 2, 2, "The group's own number nearest above a share (0 to 1) of it.";
    Func::Id, "scalar", "id(thing)", 1, 1, "The id of a node or a relation.";
    Func::Id, "scalar", "elementId(thing)", 1, 1, "The id of a node or a relation, by its newer name.";
    Func::Type, "scalar", "type(relation)", 1, 1, "The type of a relation.";
    Func::Properties, "scalar", "properties(thing)", 1, 1, "All properties of a node or a relation as a map.";
    Func::StartNode, "scalar", "startNode(relation)", 1, 1, "The node a relation starts from.";
    Func::EndNode, "scalar", "endNode(relation)", 1, 1, "The node a relation ends on.";
    Func::Length, "scalar", "length(path)", 1, 1, "How many relations a path has.";
    Func::Coalesce, "scalar", "coalesce(value, …)", 1, MANY, "The first of the values that is there.";
    Func::Exists, "scalar", "exists(value)", 1, 1, "Whether a property is there, or a pattern has a match.";
    Func::ToLower, "scalar", "toLower(text)", 1, 1, "The text in small letters.";
    Func::ToUpper, "scalar", "toUpper(text)", 1, 1, "The text in capitals.";
    Func::Trim, "scalar", "trim(text)", 1, 1, "The text without blanks at its ends.";
    Func::LTrim, "scalar", "lTrim(text)", 1, 1, "The text without blanks at its start.";
    Func::RTrim, "scalar", "rTrim(text)", 1, 1, "The text without blanks at its end.";
    Func::Replace, "scalar", "replace(text, search, with)", 3, 3, "The text with every `search` replaced.";
    Func::Substring, "scalar", "substring(text, start[, length])", 2, 3, "A piece of the text; the first letter is at 0.";
    Func::Left, "scalar", "left(text, length)", 2, 2, "The first letters of a text.";
    Func::Right, "scalar", "right(text, length)", 2, 2, "The last letters of a text.";
    Func::ToText, "scalar", "toString(value)", 1, 1, "A number, a date or a yes or no as text.";
    Func::ToInteger, "scalar", "toInteger(value)", 1, 1, "A whole number read from a text or a number, or nothing.";
    Func::ToFloat, "scalar", "toFloat(value)", 1, 1, "A number read from a text, or nothing.";
    Func::ToBoolean, "scalar", "toBoolean(value)", 1, 1, "Yes or no read from a text, or nothing.";
    Func::Abs, "scalar", "abs(number)", 1, 1, "The number without its minus.";
    Func::Ceil, "scalar", "ceil(number)", 1, 1, "The next whole number up.";
    Func::Floor, "scalar", "floor(number)", 1, 1, "The next whole number down.";
    Func::Round, "scalar", "round(number[, places])", 1, 2, "The nearest whole number, or to so many places.";
    Func::Sign, "scalar", "sign(number)", 1, 1, "-1, 0 or 1.";
    Func::Sqrt, "scalar", "sqrt(number)", 1, 1, "The square root.";
    Func::Exp, "scalar", "exp(number)", 1, 1, "e to this power.";
    Func::Log, "scalar", "log(number)", 1, 1, "The natural logarithm.";
    Func::Log10, "scalar", "log10(number)", 1, 1, "The logarithm to base ten.";
    Func::Pi, "scalar", "pi()", 0, 0, "3.14159…";
    Func::E, "scalar", "e()", 0, 0, "2.71828…";
    Func::Sin, "scalar", "sin(number)", 1, 1, "The sine of an angle in radians.";
    Func::Cos, "scalar", "cos(number)", 1, 1, "The cosine of an angle in radians.";
    Func::Tan, "scalar", "tan(number)", 1, 1, "The tangent of an angle in radians.";
    Func::Asin, "scalar", "asin(number)", 1, 1, "The angle with this sine.";
    Func::Acos, "scalar", "acos(number)", 1, 1, "The angle with this cosine.";
    Func::Atan, "scalar", "atan(number)", 1, 1, "The angle with this tangent.";
    Func::Atan2, "scalar", "atan2(y, x)", 2, 2, "The angle of a point.";
    Func::Rand, "scalar", "rand()", 0, 0, "A number by chance, from 0 up to 1.";
    Func::Date, "scalar", "date([value])", 0, 1, "Today, or the day of a text or a map, as `2026-12-22`.";
    Func::DateTime, "scalar", "datetime([value])", 0, 1, "Now, or the moment of a text or a map, as `2026-12-22T10:00:00.000Z`.";
    Func::Timestamp, "scalar", "timestamp()", 0, 0, "Now, in milliseconds since 1970.";
    Func::Duration, "scalar", "duration(value)", 1, 1, "A length of time from `'P30D'` or `{days: 30}`, to add to a date or take from it.";
    Func::Between, "scalar", "duration.between(from, to)", 2, 2, "The time between two dates, in months, days and seconds.";
    Func::InDays, "scalar", "duration.inDays(from, to)", 2, 2, "The time between two dates in days.";
    Func::Labels, "list", "labels(node)", 1, 1, "The kind of a node, in a list.";
    Func::Keys, "list", "keys(thing)", 1, 1, "The names of all properties of a node, a relation or a map.";
    Func::Nodes, "list", "nodes(path)", 1, 1, "The nodes along a path.";
    Func::Relationships, "list", "relationships(path)", 1, 1, "The relations along a path.";
    Func::Size, "list", "size(value)", 1, 1, "How many things a list has, or letters a text.";
    Func::Head, "list", "head(list)", 1, 1, "The first of a list.";
    Func::Last, "list", "last(list)", 1, 1, "The last of a list.";
    Func::Tail, "list", "tail(list)", 1, 1, "A list without its first.";
    Func::Reverse, "list", "reverse(value)", 1, 1, "A list or a text from its end.";
    Func::Range, "list", "range(from, to[, step])", 2, 3, "The whole numbers from one to another, both included.";
    Func::IsEmpty, "list", "isEmpty(value)", 1, 1, "Whether a list, a map or a text has nothing in it.";
    Func::Split, "list", "split(text, by)", 2, 2, "A text cut into a list.";
    Func::Written, "list", "all(name IN list WHERE condition)", 0, 0, "Whether every one meets the condition.";
    Func::Written, "list", "any(name IN list WHERE condition)", 0, 0, "Whether at least one meets the condition.";
    Func::Written, "list", "none(name IN list WHERE condition)", 0, 0, "Whether not one meets the condition.";
    Func::Written, "list", "single(name IN list WHERE condition)", 0, 0, "Whether exactly one meets the condition.";
    Func::Written, "list", "reduce(sum = start, name IN list | step)", 0, 0, "One value made by going through a list.";
];

/// Every function and every procedure of its own the language has.
pub fn functions() -> impl Iterator<Item = Word> {
    TABLE
        .iter()
        .map(|entry| entry.word)
        .chain(DATABASE.iter().map(|procedure| Word {
            name: procedure.name,
            signature: procedure.signature,
            summary: procedure.summary,
            class: "procedure",
        }))
}

pub(crate) fn find(name: &str) -> Option<&'static Entry> {
    TABLE
        .iter()
        .find(|entry| entry.word.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_is_listed_once_with_its_name_and_class() {
        let all: Vec<Word> = functions().collect();
        for (i, word) in all.iter().enumerate() {
            assert!(word.signature.starts_with(word.name), "{word:?}");
            assert!(word.summary.ends_with(['.', '…']), "{word:?}");
            assert!(
                ["scalar", "aggregate", "list", "procedure"].contains(&word.class),
                "{word:?}"
            );
            assert!(
                all[..i]
                    .iter()
                    .all(|w| !w.name.eq_ignore_ascii_case(word.name)),
                "{word:?} twice"
            );
        }
    }

    /// E05-REQ-09's list, word for word.
    #[test]
    fn the_functions_the_story_asks_for_are_there() {
        let asked = "id labels type properties keys startNode endNode nodes relationships length \
            size head last tail reverse range coalesce exists toLower toUpper trim lTrim rTrim \
            replace split substring left right toString toInteger toFloat toBoolean abs ceil \
            floor round sign sqrt rand date datetime timestamp count collect sum avg min max \
            stDev percentileCont all any none single reduce db.labels db.relationshipTypes \
            db.propertyKeys";
        for name in asked.split_whitespace() {
            assert!(functions().any(|w| w.name == name), "{name}");
        }
    }
}
