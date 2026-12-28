use crate::Limits;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
}

impl fmt::Display for TableRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.schema, self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Bool,
    Int8,
    Text,
}

impl ColumnType {
    pub fn sql_name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int8 => "int8",
            Self::Text => "text",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: ColumnType,
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    pub table: TableRef,
    pub columns: Vec<Column>,
    /// NOT NULL 이고 유일한 키. 비어 있으면 다음 페이지를 안정적으로 넘길 수 없다.
    pub key: Vec<String>,
}

impl TableInfo {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    pub fn key_positions(&self) -> Vec<usize> {
        self.key
            .iter()
            .filter_map(|k| self.columns.iter().position(|c| &c.name == k))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Text(String),
}

impl Value {
    pub fn has_type(&self, ty: ColumnType) -> bool {
        matches!(
            (self, ty),
            (Self::Bool(_), ColumnType::Bool)
                | (Self::Int(_), ColumnType::Int8)
                | (Self::Text(_), ColumnType::Text)
        )
    }

    fn weight(&self) -> usize {
        match self {
            Self::Null | Self::Bool(_) => 1,
            Self::Int(_) => 8,
            Self::Text(s) => s.len(),
        }
    }
}

/// 결과가 끝까지 오지 않은 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Rows,
    Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub columns: Vec<Column>,
    pub key: Vec<usize>,
    pub rows: Vec<Vec<Value>>,
    pub stop: Option<Stop>,
}

impl Page {
    /// `row` 다음부터 이어 읽을 위치. 키가 없는 테이블이면 `None`.
    pub fn cursor_after(&self, row: usize) -> Option<Vec<Value>> {
        if self.key.is_empty() {
            return None;
        }
        let row = self.rows.get(row)?;
        Some(self.key.iter().map(|&i| row[i].clone()).collect())
    }

    pub fn next_cursor(&self) -> Option<Vec<Value>> {
        self.stop?;
        self.cursor_after(self.rows.len().checked_sub(1)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlOutcome {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    pub stop: Option<Stop>,
}

/// 행과 바이트 한도를 함께 지키며 결과를 모은다.
#[derive(Debug)]
pub struct RowBuffer {
    limits: Limits,
    bytes: usize,
    rows: Vec<Vec<Value>>,
    stop: Option<Stop>,
}

impl RowBuffer {
    pub fn new(limits: Limits) -> Self {
        Self { limits, bytes: 0, rows: Vec::new(), stop: None }
    }

    /// 한도를 넘으면 행을 버리고 `false`. 첫 행은 바이트 한도를 넘어도 받아 항상 앞으로 나아간다.
    pub fn push(&mut self, row: Vec<Value>) -> bool {
        let weight: usize = row.iter().map(Value::weight).sum();
        if self.rows.len() >= self.limits.max_rows {
            self.stop = Some(Stop::Rows);
        } else if !self.rows.is_empty() && self.bytes + weight > self.limits.max_bytes {
            self.stop = Some(Stop::Bytes);
        }
        if self.stop.is_some() {
            return false;
        }
        self.bytes += weight;
        self.rows.push(row);
        true
    }

    pub fn finish(self) -> (Vec<Vec<Value>>, Option<Stop>) {
        (self.rows, self.stop)
    }
}
