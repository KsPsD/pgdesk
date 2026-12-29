use crate::{Column, TableInfo, TableRef};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// 양쪽에서 다른 것 하나. 한쪽에 없으면 빈 글자다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub what: String,
    pub left: String,
    pub right: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDiff {
    pub table: TableRef,
    /// 한쪽에만 있는 테이블. 이때 `changes` 는 비어 있다.
    pub only: Option<Side>,
    pub changes: Vec<Change>,
}

fn shape(column: &Column) -> String {
    format!("{}{}", column.type_name, if column.nullable { ", null 가능" } else { "" })
}

/// 인덱스와 외래 키를 읽지 못한 목록. 읽었다면 키가 있는 테이블에는 인덱스도 있다.
pub fn lacks_details(tables: &[TableInfo]) -> bool {
    tables.iter().any(|t| !t.key.is_empty()) && tables.iter().all(|t| t.indexed.is_empty())
}

/// 이름, 형식, 키, 인덱스의 첫 컬럼, 외래 키가 다른 테이블. 컬럼 순서와 행 수는 보지 않는다.
/// 한쪽이라도 [`lacks_details`] 면 인덱스와 외래 키는 견주지 않는다.
pub fn compare(left: &[TableInfo], right: &[TableInfo]) -> Vec<TableDiff> {
    let detailed = !lacks_details(left) && !lacks_details(right);
    let mut all: BTreeMap<&TableRef, (Option<&TableInfo>, Option<&TableInfo>)> = BTreeMap::new();
    for info in left {
        all.entry(&info.table).or_default().0 = Some(info);
    }
    for info in right {
        all.entry(&info.table).or_default().1 = Some(info);
    }
    let diff = |(table, pair): (&TableRef, (Option<&TableInfo>, Option<&TableInfo>))| {
        let (only, changes) = match pair {
            (Some(left), Some(right)) => (None, changes(left, right, detailed)),
            (Some(_), None) => (Some(Side::Left), Vec::new()),
            _ => (Some(Side::Right), Vec::new()),
        };
        TableDiff { table: table.clone(), only, changes }
    };
    all.into_iter().map(diff).filter(|d| d.only.is_some() || !d.changes.is_empty()).collect()
}

fn changes(left: &TableInfo, right: &TableInfo, detailed: bool) -> Vec<Change> {
    let mut found = Vec::new();
    let mut add = |what: String, left: String, right: String| {
        if left != right {
            found.push(Change { what, left, right });
        }
    };
    let of = |info: &TableInfo, name: &str| info.column(name).map(shape).unwrap_or_default();
    let added = right.columns.iter().filter(|c| left.column(&c.name).is_none());
    for column in left.columns.iter().chain(added) {
        let name = &column.name;
        add(format!("컬럼 {name}"), of(left, name), of(right, name));
    }
    add("키".into(), left.key.join(", "), right.key.join(", "));
    if !detailed {
        return found;
    }
    let indexed = |info: &TableInfo| {
        let mut names = info.indexed.clone();
        names.sort();
        names.join(", ")
    };
    add("인덱스의 첫 컬럼".into(), indexed(left), indexed(right));
    let links = |info: &TableInfo| {
        let mut all: Vec<_> = info
            .links
            .iter()
            .map(|l| format!("{} → {}({})", l.columns.join(", "), l.to, l.to_columns.join(", ")))
            .collect();
        all.sort();
        all.dedup();
        all.join("; ")
    };
    add("외래 키".into(), links(left), links(right));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeSource;
    use crate::{Client, Command, Output};
    use std::time::Duration;

    #[tokio::test]
    async fn only_real_differences_are_listed() {
        let client = Client::new(FakeSource::default);
        let Ok(Output::Tables(left)) = client.call(Command::Tables, Duration::from_secs(1)).await
        else {
            panic!("목록이 필요하다")
        };
        let mut right = left.clone();
        right.reverse();
        assert!(compare(&left, &right).is_empty(), "순서는 차이가 아니다");

        right.retain(|t| t.table.name != "events_without_key");
        let customers = right.iter_mut().find(|t| t.table.name == "customers").unwrap();
        customers.rows = None;
        customers.columns.retain(|c| c.name != "city");
        customers.columns[0].type_name = "uuid".into();
        customers.columns[1].name = "이름".into();
        customers.indexed.clear();
        let diff = compare(&left, &right);
        assert_eq!(diff.len(), 2);
        let what: Vec<_> = diff[0].changes.iter().map(|c| c.what.as_str()).collect();
        assert_eq!(what, ["컬럼 id", "컬럼 name", "컬럼 city", "컬럼 이름", "인덱스의 첫 컬럼"]);
        let city = &diff[0].changes[2];
        assert_eq!((city.left.as_str(), city.right.as_str()), ("text, null 가능", ""));
        let mut unread = left.clone();
        unread.iter_mut().for_each(|t| (t.indexed, t.links) = Default::default());
        assert!(lacks_details(&unread) && !lacks_details(&left));
        assert!(compare(&left, &unread).is_empty(), "못 읽은 것은 없는 것이 아니다");
        assert_eq!((diff[1].only, diff[1].changes.len()), (Some(Side::Left), 0));
    }
}
