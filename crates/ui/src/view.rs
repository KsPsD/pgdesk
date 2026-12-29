use askama::Template;
use pgdesk_core::{Column, Page, Stop, TableInfo, TableRef, Value};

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
        Self { source: source.into(), sources, demo: source == "demo", production, schemas }
    }
}

pub struct Head {
    pub name: String,
    pub ty: String,
    pub key: bool,
    pub nullable: bool,
}

pub struct Cell {
    pub class: &'static str,
    pub text: String,
}

pub struct Grid {
    pub heads: Vec<Head>,
    pub rows: Vec<Vec<Cell>>,
    pub stop: Option<&'static str>,
}

impl Grid {
    pub fn new(columns: &[Column], key: &[usize], rows: &[Vec<Value>], stop: Option<Stop>) -> Self {
        let cell = |value: &Value| Cell {
            class: match value {
                Value::Null => "null",
                Value::Int(_) => "num",
                Value::Text(s) if s.is_empty() => "empty",
                _ => "",
            },
            text: text(value),
        };
        Self {
            heads: columns
                .iter()
                .enumerate()
                .map(|(i, c)| Head {
                    name: c.name.clone(),
                    ty: c.type_name.clone(),
                    key: key.contains(&i),
                    nullable: c.nullable,
                })
                .collect(),
            rows: rows.iter().map(|row| row.iter().map(cell).collect()).collect(),
            stop: stop.map(|s| match s {
                Stop::Rows => "행 한도까지만 가져왔습니다",
                Stop::Bytes => "크기 한도까지만 가져왔습니다",
            }),
        }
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
    pub columns: Vec<String>,
    pub ops: [(&'static str, &'static str); 7],
    pub filters: Vec<FilterRow>,
    pub sql: String,
    pub params: Vec<String>,
    pub grid: Option<Grid>,
    pub has_key: bool,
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
            columns: info.columns.iter().map(|c| c.name.clone()).collect(),
            ops: OPS,
            filters,
            sql: String::new(),
            params: Vec::new(),
            grid: None,
            has_key: !info.key.is_empty(),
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
        for value in after {
            query.append_pair("a", &text(value));
        }
        query.finish()
    }

    pub fn set_page(&mut self, page: &Page) {
        self.grid = Some(Grid::new(&page.columns, &page.key, &page.rows, page.stop));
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
    pub grid: Option<Grid>,
    pub error: Option<String>,
}
