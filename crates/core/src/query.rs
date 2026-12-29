use crate::{Column, ColumnType, DbError, Limits, TableInfo, TableRef, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterOp {
    Eq,
    Ne,
    Lt,
    Gt,
    Contains,
    IsNull,
    NotNull,
}

impl FilterOp {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "eq" => Self::Eq,
            "ne" => Self::Ne,
            "lt" => Self::Lt,
            "gt" => Self::Gt,
            "contains" => Self::Contains,
            "is_null" => Self::IsNull,
            "not_null" => Self::NotNull,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub column: String,
    pub op: FilterOp,
    pub value: Option<Value>,
}

impl Filter {
    /// SQL과 같은 규칙: NULL 은 어떤 비교도 만족하지 않는다.
    pub fn matches(&self, cell: &Value) -> bool {
        match self.op {
            FilterOp::IsNull => return *cell == Value::Null,
            FilterOp::NotNull => return *cell != Value::Null,
            _ => {}
        }
        let Some(want) = &self.value else { return false };
        if *cell == Value::Null {
            return false;
        }
        match self.op {
            FilterOp::Eq => cell == want,
            FilterOp::Ne => cell != want,
            FilterOp::Lt => cell < want,
            FilterOp::Gt => cell > want,
            FilterOp::Contains => match (cell, want) {
                (Value::Text(cell), Value::Text(want)) => cell.contains(want.as_str()),
                _ => false,
            },
            FilterOp::IsNull | FilterOp::NotNull => unreachable!(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sort {
    pub column: String,
    pub desc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseRequest {
    pub table: TableRef,
    pub filters: Vec<Filter>,
    /// 없으면 키 순서.
    pub sort: Option<Sort>,
    /// 이 위치 다음부터 읽는다. [`BrowseRequest::order`] 와 같은 순서다.
    pub after: Option<Vec<Value>>,
    pub limits: Limits,
}

fn invalid(message: &str) -> DbError {
    DbError::InvalidRequest(message.into())
}

impl BrowseRequest {
    /// 이어 읽을 위치를 이루는 컬럼. 키가 없으면 이어 읽을 수 없다.
    pub fn order<'a>(&'a self, info: &'a TableInfo) -> Vec<&'a str> {
        if info.key.is_empty() {
            return Vec::new();
        }
        let sort = self.sort.as_ref().map(|s| s.column.as_str());
        let rest = info.key.iter().map(String::as_str).filter(|k| Some(*k) != sort);
        sort.into_iter().chain(rest).collect()
    }

    pub fn validate(&self, info: &TableInfo) -> Result<(), DbError> {
        self.limits.validate()?;
        if self.table != info.table {
            return Err(invalid("테이블 정보가 요청과 다릅니다"));
        }
        for filter in &self.filters {
            let column = info
                .column(&filter.column)
                .ok_or_else(|| invalid("필터에 없는 컬럼이 있습니다"))?;
            let ok = match (filter.op, &filter.value) {
                (FilterOp::IsNull | FilterOp::NotNull, value) => value.is_none(),
                (_, None) => false,
                (FilterOp::Contains, Some(v)) => {
                    matches!(column.ty, ColumnType::Text | ColumnType::Other)
                        && v.has_type(column.ty)
                }
                (FilterOp::Lt | FilterOp::Gt, Some(v)) => {
                    column.ty != ColumnType::Bool && v.has_type(column.ty)
                }
                (FilterOp::Eq | FilterOp::Ne, Some(v)) => v.has_type(column.ty),
            };
            if !ok {
                return Err(invalid("필터 값이 컬럼 형식이나 연산과 맞지 않습니다"));
            }
        }
        if self.sort.as_ref().is_some_and(|s| info.column(&s.column).is_none()) {
            return Err(invalid("정렬할 컬럼이 없습니다"));
        }
        if let Some(after) = &self.after {
            let order = self.order(info);
            let ok = !order.is_empty()
                && after.len() == order.len()
                && order.iter().zip(after).all(|(name, v)| {
                    info.column(name).is_some_and(|c| {
                        v.has_type(c.ty) || (*v == Value::Null && !info.key.contains(&c.name))
                    })
                });
            if !ok {
                return Err(invalid("이어 읽을 위치가 테이블 키와 맞지 않습니다"));
            }
        }
        Ok(())
    }
}

/// 이보다 작은 테이블은 전부 읽어도 빠르다.
const BIG: i64 = 100_000;

/// 인덱스를 못 타 큰 테이블을 전부 읽을 조회인지 어림한다. 이유를 돌려준다.
/// 통계가 없거나 뷰이면 알 수 없어 넘어간다. 그때는 제한 시간이 막는다.
pub fn slow_reason(info: &TableInfo, request: &BrowseRequest) -> Option<&'static str> {
    if info.rows? < BIG {
        return None;
    }
    let indexed = |name: &String| info.indexed.contains(name);
    let narrows = |ops: &[FilterOp]| {
        request.filters.iter().any(|f| ops.contains(&f.op) && indexed(&f.column))
    };
    if request.sort.as_ref().is_some_and(|s| !indexed(&s.column)) && !narrows(&[FilterOp::Eq]) {
        return Some("인덱스가 없는 컬럼으로 정렬합니다");
    }
    let fast = [FilterOp::Eq, FilterOp::Lt, FilterOp::Gt, FilterOp::IsNull];
    (!request.filters.is_empty() && !narrows(&fast)).then_some("인덱스를 쓸 수 없는 필터입니다")
}

/// 사용자가 입력한 글자를 컬럼 형식에 맞는 값으로 바꾼다.
pub fn parse_value(ty: ColumnType, text: &str) -> Result<Value, DbError> {
    match ty {
        ColumnType::Text | ColumnType::Other => Ok(Value::Text(text.into())),
        ColumnType::Int8 => {
            text.trim().parse().map(Value::Int).map_err(|_| invalid("정수를 입력하세요"))
        }
        ColumnType::Bool => match text.trim() {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(invalid("true 또는 false 를 입력하세요")),
        },
    }
}

/// 값은 항상 `params` 로 분리한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlQuery {
    pub text: String,
    pub params: Vec<Value>,
}

fn quote_ident(name: &str) -> Result<String, DbError> {
    if name.is_empty() || name.contains('\0') {
        return Err(invalid("사용할 수 없는 이름입니다"));
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// `ORDER BY` 의 맨 이름은 형 변환한 출력 컬럼을 먼저 가리키므로 항상 테이블을 붙인다.
fn qualified(name: &str) -> Result<String, DbError> {
    Ok(format!("t.{}", quote_ident(name)?))
}

/// 페이지 조회 SQL. 더 있는지 알기 위해 한 행을 더 요청한다.
pub fn browse_sql(info: &TableInfo, request: &BrowseRequest) -> Result<SqlQuery, DbError> {
    request.validate(info)?;
    let mut params = Vec::new();
    let mut bind = |value: &Value, column: &Column| {
        params.push(value.clone());
        let base = format!("${}::{}", params.len(), column.ty.sql_name());
        if column.ty == ColumnType::Other { format!("{base}::{}", column.type_name) } else { base }
    };
    let find = |name: &str| info.column(name).ok_or_else(|| invalid("없는 컬럼입니다"));

    let text_column = Column {
        name: String::new(),
        ty: ColumnType::Text,
        type_name: "text".into(),
        nullable: false,
    };
    let mut conditions = Vec::new();
    for filter in &request.filters {
        let name = qualified(&filter.column)?;
        let column = find(&filter.column)?;
        conditions.push(match (filter.op, &filter.value) {
            (FilterOp::IsNull, _) => format!("{name} IS NULL"),
            (FilterOp::NotNull, _) => format!("{name} IS NOT NULL"),
            (_, None) => return Err(invalid("필터 값이 없습니다")),
            (FilterOp::Eq, Some(v)) => format!("{name} = {}", bind(v, column)),
            (FilterOp::Ne, Some(v)) => format!("{name} <> {}", bind(v, column)),
            (FilterOp::Lt, Some(v)) => format!("{name} < {}", bind(v, column)),
            (FilterOp::Gt, Some(v)) => format!("{name} > {}", bind(v, column)),
            // LIKE 와 달리 % 와 _ 를 특별하게 다루지 않는다.
            (FilterOp::Contains, Some(v)) => {
                format!("strpos({name}::text, {}) > 0", bind(v, &text_column))
            }
        });
    }

    let desc = request.sort.as_ref().is_some_and(|s| s.desc);
    let mut order = request.order(info);
    if let (true, Some(sort)) = (order.is_empty(), &request.sort) {
        order.push(&sort.column);
    }
    let names = order.iter().map(|k| qualified(k)).collect::<Result<Vec<_>, _>>()?;
    if let Some(after) = &request.after {
        // NULL 은 서버 기본대로 오름차순에서 끝, 내림차순에서 처음이다. 인덱스를 그대로 탈 수 있다.
        let null = after[0] == Value::Null;
        let from = usize::from(null);
        let marks = order[from..]
            .iter()
            .zip(&after[from..])
            .map(|(k, v)| Ok(bind(v, find(k)?)))
            .collect::<Result<Vec<_>, DbError>>()?;
        let op = if desc { "<" } else { ">" };
        let rest = format!("({}) {op} ({})", names[from..].join(", "), marks.join(", "));
        let first = &names[0];
        let nullable = !info.key.iter().any(|k| k == order[0]);
        conditions.push(match (null, desc) {
            (true, false) => format!("{first} IS NULL AND {rest}"),
            (true, true) => format!("({first} IS NOT NULL OR {rest})"),
            (false, false) if nullable && find(order[0])?.nullable => {
                format!("({rest} OR {first} IS NULL)")
            }
            (false, _) => rest,
        });
    }

    let columns = info
        .columns
        .iter()
        .map(|c| {
            let name = qualified(&c.name)?;
            Ok(if c.ty == ColumnType::Other { format!("{name}::text") } else { name })
        })
        .collect::<Result<Vec<_>, DbError>>()?;
    let mut text = format!(
        "SELECT {} FROM {}.{} AS t",
        columns.join(", "),
        quote_ident(&info.table.schema)?,
        quote_ident(&info.table.name)?
    );
    if !conditions.is_empty() {
        text.push_str(&format!(" WHERE {}", conditions.join(" AND ")));
    }
    if !names.is_empty() {
        let direction = if desc { " DESC" } else { "" };
        let by: Vec<_> = names.iter().map(|n| format!("{n}{direction}")).collect();
        text.push_str(&format!(" ORDER BY {}", by.join(", ")));
    }
    text.push_str(&format!(" LIMIT {}", request.limits.max_rows + 1));
    Ok(SqlQuery { text, params })
}
