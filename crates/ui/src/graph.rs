//! 관계도의 자리를 정한다. 왼쪽은 이 테이블을 가리키는 것, 오른쪽은 이 테이블이 가리키는 것이다.

use crate::view::{Nav, path};
use askama::Template;
use pgdesk_core::{TableInfo, TableRef, lacks_details, relations};

const BOX: i32 = 270;
const TALL: i32 = 46;
const ROW: i32 = TALL + 12;
const GAP: i32 = 90;
/// 한쪽에 먼저 보여 주는 수.
const FIRST: usize = 12;
/// 상자 한 줄에 들어가는 폭. 영문이 1, 한글처럼 넓은 글자는 2다.
const LETTERS: usize = 34;

pub struct Node {
    pub x: i32,
    pub y: i32,
    pub name: String,
    pub note: String,
    /// 줄이지 않은 내용.
    pub full: String,
    /// 읽을 권한이 없는 테이블이면 없다.
    pub href: Option<String>,
    pub guessed: bool,
}

pub struct Line {
    pub d: String,
    pub guessed: bool,
}

#[derive(Template)]
#[template(path = "graph.html")]
pub struct GraphPage {
    pub nav: Nav,
    pub name: String,
    pub data: String,
    pub wide: i32,
    pub tall: i32,
    pub center: Node,
    pub nodes: Vec<Node>,
    pub lines: Vec<Line>,
    /// 자기 자신을 가리키는 외래 키.
    pub own: String,
    /// 외래 키를 읽지 못했다.
    pub partial: bool,
    pub partition: bool,
    /// 들어오는 테이블과 나가는 테이블의 전체 수.
    pub counts: (usize, usize),
    /// 다 보여 주지 않았을 때의 전체 보기 주소.
    pub more: Option<String>,
}

/// 테이블 하나와 이어진 컬럼들.
struct Side {
    table: TableRef,
    pairs: Vec<String>,
    guessed: bool,
}

fn add(sides: &mut Vec<Side>, table: &TableRef, pair: String, guessed: bool) {
    match sides.iter_mut().find(|s| s.table == *table) {
        // 외래 키가 먼저 오므로 하나라도 있으면 실선이다.
        Some(side) => side.pairs.push(pair),
        None => sides.push(Side { table: table.clone(), pairs: vec![pair], guessed }),
    }
}

fn short(text: &str) -> String {
    let wide = |c: char| if c.is_ascii() { 1 } else { 2 };
    if text.chars().map(wide).sum::<usize>() <= LETTERS {
        return text.into();
    }
    let mut left = LETTERS - wide('…');
    let fits = |c: &char| left.checked_sub(wide(*c)).map(|rest| left = rest).is_some();
    text.chars().take_while(fits).chain(['…']).collect()
}

pub fn address(table: &TableRef) -> String {
    path(table).replacen("/t/", "/graph/", 1)
}

impl GraphPage {
    pub fn new(nav: Nav, tables: &[TableInfo], info: &TableInfo, all: bool) -> Self {
        let (mut left, mut right, mut own) = (Vec::new(), Vec::new(), Vec::new());
        for r in relations(tables, &info.table) {
            let mark = if r.guessed { " (짐작)" } else { "" };
            let (from, to) = (r.link.columns.join(", "), r.link.to_columns.join(", "));
            let pair = format!("{from} → {to}{mark}");
            if r.from == r.link.to {
                own.push(pair);
            } else if r.from == info.table {
                add(&mut right, &r.link.to, pair, r.guessed);
            } else {
                add(&mut left, &r.from, pair, r.guessed);
            }
        }
        let counts = (left.len(), right.len());
        let shown = if all { usize::MAX } else { FIRST };
        let more = counts.0.max(counts.1) > shown;
        left.truncate(shown);
        right.truncate(shown);

        let rows = left.len().max(right.len()).max(1) as i32;
        let tall = rows * ROW;
        // 길게 펴도 가운데 상자는 첫 화면에 둔다.
        let middle = (tall / 2).min(FIRST as i32 * ROW / 2);
        let center_x = BOX + GAP;
        let (mut nodes, mut lines) = (Vec::new(), Vec::new());
        for (sides, x, from, to) in [
            (left, 0, BOX, center_x),
            (right, center_x + BOX + GAP, center_x + BOX, center_x + BOX + GAP),
        ] {
            let top = (middle - sides.len() as i32 * ROW / 2).max(0);
            for (i, side) in sides.into_iter().enumerate() {
                let y = top + i as i32 * ROW + (ROW - TALL) / 2;
                let at = y + TALL / 2;
                let (start, end) = if x == 0 { (at, middle) } else { (middle, at) };
                let bend = i32::midpoint(from, to);
                // 화살촉이 상자에 닿기 전에 선을 멈춘다.
                lines.push(Line {
                    d: format!("M{from} {start}C{bend} {start} {bend} {end} {} {end}", to - 8),
                    guessed: side.guessed,
                });
                let same = side.table.schema == info.table.schema;
                let name = if same { side.table.name.clone() } else { side.table.to_string() };
                let note = side.pairs.join("; ");
                let readable = tables.iter().any(|t| t.table == side.table);
                nodes.push(Node {
                    x,
                    y,
                    name: short(&name),
                    note: short(&note),
                    full: format!(
                        "{}\n{}{}",
                        side.table,
                        side.pairs.join("\n"),
                        if readable { "" } else { "\n읽을 권한이 없습니다" }
                    ),
                    href: readable.then(|| address(&side.table)),
                    guessed: side.guessed,
                });
            }
        }
        let note = format!(
            "키: {}",
            if info.key.is_empty() { "없음".into() } else { info.key.join(", ") }
        );
        Self {
            nav,
            name: info.table.to_string(),
            data: path(&info.table),
            wide: 3 * BOX + 2 * GAP,
            tall,
            center: Node {
                x: center_x,
                y: middle - TALL / 2,
                name: short(&info.table.name),
                note: short(&note),
                full: format!("{}\n{note}", info.table),
                href: None,
                guessed: false,
            },
            nodes,
            lines,
            own: own.join("; "),
            partial: lacks_details(tables),
            partition: info.partition,
            counts,
            more: more.then(|| format!("{}?all=1", address(&info.table))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pgdesk_core::{Column, ColumnType, Link};

    fn table(name: &str, columns: &[&str]) -> TableInfo {
        let column = |name: &&str| Column {
            name: (*name).into(),
            ty: ColumnType::Int8,
            type_name: "bigint".into(),
            nullable: false,
        };
        TableInfo {
            table: TableRef { schema: "a".into(), name: name.into() },
            columns: columns.iter().map(column).collect(),
            key: vec!["id".into()],
            rows: None,
            indexed: Vec::new(),
            links: Vec::new(),
            partition: false,
        }
    }

    #[test]
    fn crowded_sides_are_cut_until_asked_and_the_center_stays_in_view() {
        let mut tables = vec![table("shop", &["id"])];
        tables.extend((0..80).map(|i| table(&format!("t{i}"), &["id", "shop_id"])));
        let graph = |all| {
            let nav = Nav::new("x", false, Vec::new(), &tables, None);
            GraphPage::new(nav, &tables, &tables[0], all)
        };
        let (cut, full) = (graph(false), graph(true));
        assert_eq!((cut.nodes.len(), cut.counts, cut.more.is_some()), (FIRST, (80, 0), true));
        assert_eq!((full.nodes.len(), full.more.is_some()), (80, false));
        assert_eq!(cut.center.y, full.center.y);
        for graph in [cut, full] {
            assert!(graph.nodes.iter().all(|n| n.guessed && n.y >= 0 && n.y + TALL <= graph.tall));
            assert!(graph.nodes.windows(2).all(|n| n[0].y + TALL <= n[1].y));
        }
    }

    fn link(column: &str, to: &str) -> Link {
        Link {
            columns: vec![column.into()],
            to: TableRef { schema: "a".into(), name: to.into() },
            to_columns: vec!["id".into()],
        }
    }

    fn html(tables: &[TableInfo]) -> String {
        let nav = Nav::new("x", false, Vec::new(), tables, None);
        GraphPage::new(nav, tables, &tables[0], false).render().unwrap()
    }

    #[test]
    fn says_what_is_guessed_missing_or_pointing_to_itself() {
        let mut tables =
            [table("orders", &["id", "parent_id", "shop_id", "shops_id"]), table("shops", &["id"])];
        let unread = html(&tables);
        assert!(unread.contains("외래 키를 읽지 못해") && unread.contains("shop_id → id (짐작)"));

        tables[0].indexed.push("id".into());
        tables[0].links = vec![link("shop_id", "shops"), link("parent_id", "orders")];
        let mixed = html(&tables);
        assert!(!mixed.contains("외래 키를 읽지 못해"));
        assert!(mixed.contains("shop_id → id\nshops_id → id (짐작)"));
        assert!(mixed.contains("자기 참조: parent_id → id"));

        tables[0].links = vec![link("parent_id", "orders"), link("shop_id", "hidden")];
        assert!(html(&tables).contains("a.hidden\nshop_id → id\n읽을 권한이 없습니다"));

        let alone =
            [TableInfo { links: vec![link("parent_id", "orders")], ..table("orders", &["id"]) }];
        let alone = html(&alone);
        assert!(alone.contains("자기 참조: parent_id → id") && !alone.contains("찾지 못했습니다"));
    }

    #[test]
    fn wide_letters_are_cut_sooner() {
        assert_eq!(short(&"a".repeat(34)), "a".repeat(34));
        assert_eq!(short(&"a".repeat(35)), format!("{}…", "a".repeat(32)));
        assert_eq!(short(&"가".repeat(18)), format!("{}…", "가".repeat(16)));
    }
}
