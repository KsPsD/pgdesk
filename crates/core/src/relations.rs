use crate::{Column, Link, TableInfo, TableRef};
use std::collections::HashMap;

/// 한 테이블에서 본 관계 하나. 방향은 `link` 그대로다: `from` 의 컬럼이 `link.to` 를 가리킨다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub from: TableRef,
    pub link: Link,
    /// 외래 키가 아니라 이름을 보고 짐작했다.
    pub guessed: bool,
}

/// `table` 이 가리키거나 `table` 을 가리키는 관계. 외래 키가 먼저 온다.
/// 다른 테이블의 파티션은 부모와 같은 관계라 짐작하지 않는다.
pub fn relations(tables: &[TableInfo], table: &TableRef) -> Vec<Relation> {
    let names = Names::new(tables);
    let mut found = Vec::new();
    for info in tables {
        let known = info.links.iter().cloned().map(|link| (link, false));
        let guess = !info.partition || info.table == *table;
        let guessed = if guess { names.guess(info) } else { Vec::new() };
        found.extend(
            known
                .chain(guessed.into_iter().map(|link| (link, true)))
                .filter(|(link, _)| info.table == *table || link.to == *table)
                .map(|(link, guessed)| Relation { from: info.table.clone(), link, guessed }),
        );
    }
    found.sort_by_key(|r| r.guessed);
    found
}

/// 이름으로 테이블을 찾는다. 스키마마다 같은 이름이 있어도 다 훑지 않게 나눠 둔다.
#[derive(Default)]
struct Names<'a> {
    exact: HashMap<&'a str, Vec<&'a TableInfo>>,
    /// 이름의 `_` 뒤부터. `push_app_users` 는 `app_users` 와 `users` 로 찾는다.
    ends: HashMap<&'a str, Vec<&'a TableInfo>>,
    /// 스키마와 이름의 뒷부분.
    near: HashMap<(&'a str, &'a str), Vec<&'a TableInfo>>,
    full: HashMap<(&'a str, &'a str), &'a TableInfo>,
}

impl<'a> Names<'a> {
    fn new(tables: &'a [TableInfo]) -> Self {
        let mut names = Self::default();
        for info in tables.iter().filter(|t| !t.partition) {
            let (schema, name) = (info.table.schema.as_str(), info.table.name.as_str());
            names.exact.entry(name).or_default().push(info);
            names.full.insert((schema, name), info);
            for (at, _) in name.match_indices('_') {
                let end = &name[at + 1..];
                names.ends.entry(end).or_default().push(info);
                names.near.entry((schema, end)).or_default().push(info);
            }
        }
        names
    }

    /// `customer_id` 같은 컬럼이 가리킬 만한 테이블. 외래 키가 있는 컬럼은 건너뛴다.
    fn guess(&self, info: &TableInfo) -> Vec<Link> {
        let linked = |name: &String| info.links.iter().any(|l| l.columns.contains(name));
        info.columns
            .iter()
            .filter(|c| !linked(&c.name))
            .filter_map(|column| {
                let to = self.target(&info.table.schema, column)?;
                // 자기 키의 이름일 뿐이다.
                (to.table != info.table).then(|| Link {
                    columns: vec![column.name.clone()],
                    to: to.table.clone(),
                    to_columns: to.key.clone(),
                })
            })
            .collect()
    }

    /// 하나로 정해지지 않으면 고르지 않는다.
    fn target(&self, schema: &str, column: &Column) -> Option<&'a TableInfo> {
        let stem = column.name.strip_suffix("_id").filter(|s| !s.is_empty())?;
        let mut forms = vec![stem.to_owned(), format!("{stem}s"), format!("{stem}es")];
        if let Some(short) = stem.strip_suffix('y') {
            forms.push(format!("{short}ies"));
        }
        // 키가 하나이고 형식이 같아야 가리킬 수 있다.
        let fits = |t: &&TableInfo| match t.key.as_slice() {
            [key] => {
                (key == "id" || *key == column.name)
                    && t.column(key).is_some_and(|k| k.type_name == column.type_name)
            }
            _ => false,
        };
        let forms = || forms.iter().map(String::as_str);
        // 같은 스키마에 이름이 똑같은 것이 있으면, 맞지 않더라도 다른 것을 고르지 않는다.
        let mut here = forms().filter_map(|f| self.full.get(&(schema, f)).copied()).peekable();
        if here.peek().is_some() {
            return only(here).filter(fits);
        }
        let near = forms().filter_map(|f| self.near.get(&(schema, f))).flatten().copied();
        let exact = forms().filter_map(|f| self.exact.get(f)).flatten().copied();
        let mut close = near.filter(fits).chain(exact).peekable();
        if close.peek().is_some() {
            return only(close).filter(fits);
        }
        only(forms().filter_map(|f| self.ends.get(f)).flatten().copied().filter(fits))
    }
}

/// 하나뿐일 때만 준다. 둘째에서 멈춘다.
fn only<T>(mut found: impl Iterator<Item = T>) -> Option<T> {
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ColumnType;

    fn table(schema: &str, name: &str, key: &str, columns: &[&str]) -> TableInfo {
        let column = |name: &&str| Column {
            name: (*name).into(),
            ty: ColumnType::Int8,
            type_name: if name.starts_with("text") { "text" } else { "bigint" }.into(),
            nullable: false,
        };
        TableInfo {
            table: TableRef { schema: schema.into(), name: name.into() },
            columns: columns.iter().map(column).collect(),
            key: vec![key.into()],
            rows: None,
            indexed: Vec::new(),
            links: Vec::new(),
            partition: false,
        }
    }

    fn guessed(tables: &[TableInfo], at: usize) -> Vec<String> {
        relations(tables, &tables[at].table)
            .iter()
            .filter(|r| r.guessed)
            .map(|r| format!("{}.{} > {}", r.from.name, r.link.columns[0], r.link.to))
            .collect()
    }

    #[test]
    fn names_point_to_the_closest_single_table() {
        let tables = [
            table("a", "orders", "id", &["id", "customer_id", "category_id", "nothing_id"]),
            table("a", "customers", "id", &["id"]),
            table("b", "customers", "id", &["id"]),
            table("a", "shop_categories", "id", &["id", "order_id"]),
        ];
        assert_eq!(
            guessed(&tables, 0),
            [
                "orders.customer_id > a.customers",
                "orders.category_id > a.shop_categories",
                "shop_categories.order_id > a.orders",
            ]
        );
        assert!(guessed(&tables, 2).is_empty());
    }

    #[test]
    fn unsure_names_are_left_out() {
        let tables = [
            // 후보가 둘, 형식이 다름, 자기 키, 키 이름이 다름
            table("a", "orders", "order_id", &["order_id", "user_id", "text_id", "plan_id"]),
            table("a", "app_users", "id", &["id"]),
            table("a", "web_users", "id", &["id"]),
            table("a", "text", "id", &["id"]),
            table("a", "plans", "code", &["code"]),
        ];
        assert!(guessed(&tables, 0).is_empty());
    }

    #[test]
    fn foreign_keys_come_first_and_are_not_guessed_again() {
        let mut tables = [
            table("a", "orders", "id", &["id", "customer_id", "shop_id"]),
            table("a", "customers", "id", &["id"]),
            table("a", "shops", "id", &["id"]),
        ];
        tables[0].links.push(Link {
            columns: vec!["shop_id".into()],
            to: tables[2].table.clone(),
            to_columns: vec!["id".into()],
        });
        let all = relations(&tables, &tables[0].table);
        let short: Vec<_> = all.iter().map(|r| (r.link.to.name.as_str(), r.guessed)).collect();
        assert_eq!(short, [("shops", false), ("customers", true)]);
        assert_eq!(relations(&tables, &tables[2].table), all[..1]);
    }

    #[test]
    fn a_better_name_that_does_not_fit_stops_the_guess() {
        let near = [
            table("a", "orders", "id", &["id", "user_id"]),
            table("a", "users", "code", &["code"]),
            table("a", "legacy_users", "id", &["id"]),
        ];
        assert!(guessed(&near, 0).is_empty());
        // 같은 스키마의 비슷한 이름과 다른 스키마의 똑같은 이름은 우열을 가릴 수 없다.
        let far = [
            table("a", "orders", "id", &["id", "customer_id"]),
            table("a", "shop_customers", "id", &["id"]),
            table("b", "customers", "id", &["id"]),
        ];
        assert!(guessed(&far, 0).is_empty());
        assert_eq!(guessed(&far[..2], 0), ["orders.customer_id > a.shop_customers"]);
    }

    #[test]
    fn partitions_do_not_repeat_the_relations_of_their_parent() {
        let mut tables = [
            table("a", "shops", "id", &["id"]),
            table("a", "events", "id", &["id", "shop_id"]),
            table("a", "events_01", "id", &["id", "shop_id"]),
        ];
        tables[2].partition = true;
        assert_eq!(guessed(&tables, 0), ["events.shop_id > a.shops"]);
        assert_eq!(guessed(&tables, 2), ["events_01.shop_id > a.shops"]);
    }

    #[test]
    fn many_schemas_with_the_same_tables_stay_fast() {
        let mut tables = Vec::new();
        for i in 0..4000 {
            let schema = format!("s{i}");
            tables.push(table(&schema, "orders", "id", &["id", "customer_id"]));
            tables.push(table(&schema, "customers", "id", &["id"]));
        }
        let started = std::time::Instant::now();
        assert_eq!(guessed(&tables, 0), ["orders.customer_id > s0.customers"]);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}
