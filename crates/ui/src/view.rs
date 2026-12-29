use crate::questions::Question;
use askama::Template;
use pgdesk_core::{
    Column, Page, Side, Sort, Stop, TableDiff, TableInfo, TableRef, Value, is_private,
};
use serde_json::json;

const OPS: [(&str, &str); 7] = [
    ("eq", "="),
    ("ne", "≠"),
    ("lt", "<"),
    ("gt", ">"),
    ("contains", "포함"),
    ("is_null", "NULL"),
    ("not_null", "NULL 아님"),
];

pub fn text(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Text(s) => s.clone(),
    }
}

pub fn path(table: &TableRef) -> String {
    let encode = |s: &str| {
        // 경로에서는 공백을 + 로 쓸 수 없다.
        form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20")
    };
    format!("/t/{}/{}", encode(&table.schema), encode(&table.name))
}

pub struct Nav {
    pub source: String,
    /// 이름, 보이는 글자, 지금 고른 것인지
    pub sources: Vec<(String, String, bool)>,
    pub demo: bool,
    pub production: bool,
    /// 테스트 연결인데 쓰기 권한이 있는 계정.
    pub writable: bool,
    pub schemas: Vec<(String, Vec<NavTable>)>,
}

pub struct NavTable {
    pub name: String,
    pub href: String,
    pub current: bool,
}

impl Nav {
    pub fn new(
        source: &str,
        production: bool,
        names: Vec<(String, bool)>,
        tables: &[TableInfo],
        current: Option<&TableRef>,
    ) -> Self {
        let mut sources: Vec<_> = std::iter::once(("demo".to_owned(), false))
            .chain(names)
            .map(|(name, production)| {
                let label = match (name.as_str(), production) {
                    ("demo", _) => "모의 데이터".into(),
                    (_, true) => format!("{name} (프로덕션)"),
                    (_, false) => name.clone(),
                };
                let chosen = name == source;
                (name, label, chosen)
            })
            .collect();
        // 설정에서 지웠어도 지금 쓰는 연결은 보여 준다.
        if !sources.iter().any(|s| s.2) {
            sources.push((source.into(), source.into(), true));
        }
        let mut sorted: Vec<_> = tables.iter().map(|t| &t.table).collect();
        sorted.sort();
        let mut schemas: Vec<(String, Vec<NavTable>)> = Vec::new();
        for table in sorted {
            let item = NavTable {
                name: table.name.clone(),
                href: path(table),
                current: Some(table) == current,
            };
            match schemas.last_mut() {
                Some((schema, items)) if *schema == table.schema => items.push(item),
                _ => schemas.push((table.schema.clone(), vec![item])),
            }
        }
        Self {
            source: source.into(),
            sources,
            demo: source == "demo",
            production,
            writable: false,
            schemas,
        }
    }
}

pub struct Head {
    pub name: String,
    pub ty: String,
    pub key: bool,
    pub nullable: bool,
    pub hidden: bool,
    pub masked: bool,
    pub indexed: bool,
    /// 지금 이 컬럼으로 정렬했으면 화살표.
    pub arrow: &'static str,
    /// 눌렀을 때의 정렬: `asc`, `desc`, 빈 글자(키 순서).
    pub next: &'static str,
    /// 외래 키로 이어진 테이블들. 앞의 것은 이 행이 가리키는 곳이다.
    pub links: String,
    pub points: bool,
}

pub struct Cell {
    pub class: &'static str,
    pub text: String,
}

impl Cell {
    fn new(value: &Value) -> Self {
        let class = match value {
            Value::Null => "null",
            Value::Int(_) => "num",
            Value::Text(s) if s.is_empty() => "empty",
            _ => "",
        };
        Self { class, text: text(value) }
    }
}

pub struct Grid {
    pub heads: Vec<Head>,
    /// 컬럼 이름을 눌러 정렬할 수 있는지.
    pub sortable: bool,
    pub rows: Vec<Vec<Cell>>,
    pub stop: Option<&'static str>,
}

impl Grid {
    pub fn new(columns: &[Column], key: &[usize], rows: &[Vec<Value>], stop: Option<Stop>) -> Self {
        Self {
            heads: columns
                .iter()
                .enumerate()
                .map(|(i, c)| Head {
                    name: c.name.clone(),
                    ty: c.type_name.clone(),
                    key: key.contains(&i),
                    nullable: c.nullable,
                    hidden: false,
                    masked: false,
                    indexed: false,
                    arrow: "",
                    next: "asc",
                    links: String::new(),
                    points: false,
                })
                .collect(),
            sortable: false,
            rows: rows.iter().map(|row| row.iter().map(Cell::new).collect()).collect(),
            stop: stop.map(|s| match s {
                Stop::Rows => "행 한도까지만 가져왔습니다",
                Stop::Bytes => "크기 한도까지만 가져왔습니다",
            }),
        }
    }

    /// 고객 정보로 보이는 컬럼을 가린다. 셀을 누르면 보인다.
    pub fn mask(&mut self, table: &str) {
        for head in &mut self.heads {
            head.masked = is_private(table, &head.name);
        }
    }

    /// 테이블을 볼 때만 있는 것: 정렬, 숨긴 컬럼, 외래 키.
    fn describe(
        &mut self,
        info: &TableInfo,
        tables: &[TableInfo],
        sort: Option<&Sort>,
        hidden: &[String],
    ) {
        self.sortable = true;
        for head in &mut self.heads {
            head.hidden = hidden.contains(&head.name);
            head.indexed = info.indexed.contains(&head.name);
            (head.arrow, head.next) = match sort.filter(|s| s.column == head.name) {
                Some(sort) if sort.desc => ("▼", ""),
                Some(_) => ("▲", "desc"),
                None => ("", "asc"),
            };
            let readable = |table: &TableRef| tables.iter().any(|t| t.table == *table);
            let link = |table: &TableRef, from: &[String], to: &[String], out: bool| {
                let pairs: Vec<_> = from.iter().zip(to).collect();
                json!({ "path": path(table), "to": format!("{}.{}", table.name, to.join(", ")), "pairs": pairs, "out": out })
            };
            let mut links: Vec<_> = info
                .links
                .iter()
                .filter(|l| l.columns.contains(&head.name) && readable(&l.to))
                .map(|l| link(&l.to, &l.columns, &l.to_columns, true))
                .collect();
            head.points = !links.is_empty();
            for other in tables {
                let back = other.links.iter();
                let back = back.filter(|l| l.to == info.table && l.to_columns.contains(&head.name));
                links.extend(back.map(|l| link(&other.table, &l.to_columns, &l.columns, false)));
            }
            if !links.is_empty() {
                head.links = json!(links).to_string();
            }
        }
    }
}

/// 한눈에 읽을 만큼만 정확하게 적는다.
pub fn about(rows: i64) -> String {
    match rows {
        100_000_000.. => format!("약 {:.1}억 행", rows as f64 / 1e8),
        10_000.. => format!("약 {}만 행", (rows + 5_000) / 10_000),
        _ => format!("약 {rows}행"),
    }
}

#[derive(Default)]
pub struct FilterRow {
    pub column: String,
    pub op: String,
    pub value: String,
}

impl FilterRow {
    fn is_column(&self, name: &str) -> bool {
        self.column == name
    }

    fn is_op(&self, op: &str) -> bool {
        self.op == op
    }
}

#[derive(Template)]
#[template(path = "home.html")]
pub struct HomePage {
    pub nav: Nav,
    pub error: Option<String>,
}

#[derive(Template)]
#[template(path = "table.html")]
pub struct TablePage {
    pub nav: Nav,
    pub schema: String,
    pub name: String,
    pub path: String,
    pub graph: String,
    pub columns: Vec<String>,
    pub ops: [(&'static str, &'static str); 7],
    pub filters: Vec<FilterRow>,
    pub sql: String,
    pub params: Vec<String>,
    pub grid: Option<Grid>,
    pub has_key: bool,
    pub size: Option<String>,
    pub sort: Option<Sort>,
    pub hidden: Vec<String>,
    /// 느릴 수 있다는 것을 알고 실행했다.
    pub forced: bool,
    pub warning: Option<&'static str>,
    /// 실행하지 않고 물어볼 때, 그래도 실행할 주소.
    pub anyway: Option<String>,
    pub first: Option<String>,
    pub next: Option<String>,
    pub error: Option<String>,
}

impl TablePage {
    pub fn new(nav: Nav, info: &TableInfo, filters: Vec<FilterRow>) -> Self {
        Self {
            nav,
            schema: info.table.schema.clone(),
            name: info.table.name.clone(),
            path: path(&info.table),
            graph: crate::graph::address(&info.table),
            columns: info.columns.iter().map(|c| c.name.clone()).collect(),
            ops: OPS,
            filters,
            sql: String::new(),
            params: Vec::new(),
            grid: None,
            has_key: !info.key.is_empty(),
            size: info.rows.map(about),
            sort: None,
            hidden: Vec::new(),
            forced: false,
            warning: None,
            anyway: None,
            first: None,
            next: None,
            error: None,
        }
    }

    pub fn query(&self, after: &[Value]) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        for f in &self.filters {
            query.append_pair("c", &f.column).append_pair("o", &f.op).append_pair("v", &f.value);
        }
        if let Some(sort) = &self.sort {
            query.append_pair("s", &sort.column).append_pair("d", self.direction());
        }
        if self.forced {
            query.append_pair("x", "1");
        }
        for value in after {
            // 글자 "NULL" 과 구분한다.
            match value {
                Value::Null => query.append_pair("z", ""),
                value => query.append_pair("a", &text(value)),
            };
        }
        query.finish()
    }

    pub fn direction(&self) -> &'static str {
        if self.sort.as_ref().is_some_and(|s| s.desc) { "desc" } else { "asc" }
    }

    fn is_hidden(&self, column: &str) -> bool {
        self.hidden.iter().any(|h| h == column)
    }

    pub fn set_page(&mut self, page: &Page, info: &TableInfo, tables: &[TableInfo]) {
        let mut grid = Grid::new(&page.columns, &page.key, &page.rows, page.stop);
        grid.describe(info, tables, self.sort.as_ref(), &self.hidden);
        if self.nav.production {
            grid.mask(&self.name);
        }
        self.grid = Some(grid);
    }
}

#[derive(Template)]
#[template(path = "sql.html")]
pub struct SqlPage {
    pub nav: Nav,
    pub history: Vec<String>,
    /// 이름과 SQL.
    pub saved: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "saved.html")]
pub struct SavedList {
    pub saved: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "sql_result.html")]
pub struct SqlResult {
    /// 실행하지 않고 물을 때의 이유와, 그대로 되돌려받을 확인 글자.
    pub ask: Option<(String, String)>,
    pub grid: Option<Grid>,
    pub error: Option<String>,
}

#[derive(Template)]
#[template(path = "agents.html")]
pub struct AgentsPage {
    pub nav: Nav,
    pub questions: Vec<Question>,
}

pub struct Diff {
    pub changed: Vec<TableDiff>,
    /// 한쪽에만 있는 테이블.
    pub left: Vec<TableRef>,
    pub right: Vec<TableRef>,
}

impl Diff {
    pub fn new(all: Vec<TableDiff>) -> Self {
        let (mut changed, mut left, mut right) = (Vec::new(), Vec::new(), Vec::new());
        for diff in all {
            match diff.only {
                Some(Side::Left) => left.push(diff.table),
                Some(Side::Right) => right.push(diff.table),
                None => changed.push(diff),
            }
        }
        Self { changed, left, right }
    }

    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.left.is_empty() && self.right.is_empty()
    }
}

#[derive(Template)]
#[template(path = "compare.html")]
pub struct ComparePage {
    pub nav: Nav,
    pub with: String,
    pub diff: Option<Diff>,
    /// 한쪽의 인덱스와 외래 키를 읽지 못해 비교에서 뺐다.
    pub partial: bool,
    pub error: Option<String>,
}

impl ComparePage {
    fn is_with(&self, name: &str) -> bool {
        self.with == name
    }
}

/// 두 연결에서 읽은 컬럼 하나. 컬럼이나 행이 없는 쪽은 `None` 이다.
pub struct Pair {
    pub name: String,
    pub masked: bool,
    pub differs: bool,
    pub sides: [Option<Cell>; 2],
}

#[derive(Template)]
#[template(path = "row.html")]
pub struct RowPage {
    pub nav: Nav,
    pub name: String,
    pub back: String,
    pub with: String,
    pub cells: Vec<Pair>,
    pub note: String,
    pub error: Option<String>,
}

impl RowPage {
    /// 행이 양쪽에 다 있을 때만 다른 값을 표시한다. `cover` 면 고객 정보로 보이는 컬럼을 가린다.
    pub fn set_rows(&mut self, table: &str, left: &Page, right: &Page, cover: bool) {
        let both = !left.rows.is_empty() && !right.rows.is_empty();
        let cell = |page: &Page, name: &str| {
            let at = page.columns.iter().position(|c| c.name == name)?;
            Some(Cell::new(&page.rows.first()?[at]))
        };
        let added = right.columns.iter().filter(|c| left.columns.iter().all(|l| l.name != c.name));
        self.cells = left
            .columns
            .iter()
            .chain(added)
            .map(|c| {
                let sides = [cell(left, &c.name), cell(right, &c.name)];
                let differs = both
                    && match &sides {
                        [Some(a), Some(b)] => {
                            a.text != b.text || (a.class == "null") != (b.class == "null")
                        }
                        _ => true,
                    };
                let masked = cover && is_private(table, &c.name);
                Pair { name: c.name.clone(), masked, differs, sides }
            })
            .collect();
        let differing = self.cells.iter().filter(|c| c.differs).count();
        self.note = match (left.rows.is_empty(), right.rows.is_empty()) {
            (true, true) => "두 연결 모두 이 키의 행이 없습니다".into(),
            (true, false) => format!("{} 에 이 키의 행이 없습니다", self.nav.source),
            (false, true) => format!("{} 에 이 키의 행이 없습니다", self.with),
            _ if differing == 0 => "모든 값이 같습니다".into(),
            _ => format!("{differing}개 컬럼이 다릅니다"),
        };
    }
}
