use crate::{ColumnType, DbError, Limits, TableInfo, TableRef, Value};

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
pub struct BrowseRequest {
    pub table: TableRef,
    pub filters: Vec<Filter>,
    /// 이 키 다음부터 읽는다.
    pub after: Option<Vec<Value>>,
    pub limits: Limits,
}

fn invalid(message: &str) -> DbError {
    DbError::InvalidRequest(message.into())
}

impl BrowseRequest {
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
                    column.ty == ColumnType::Text && v.has_type(column.ty)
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
        if let Some(after) = &self.after {
            let ok = !info.key.is_empty()
                && after.len() == info.key.len()
                && info
                    .key
                    .iter()
                    .zip(after)
                    .all(|(k, v)| info.column(k).is_some_and(|c| v.has_type(c.ty)));
            if !ok {
                return Err(invalid("이어 읽을 위치가 테이블 키와 맞지 않습니다"));
            }
        }
        Ok(())
    }
}

/// 사용자가 입력한 글자를 컬럼 형식에 맞는 값으로 바꾼다.
pub fn parse_value(ty: ColumnType, text: &str) -> Result<Value, DbError> {
    match ty {
        ColumnType::Text => Ok(Value::Text(text.into())),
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

/// 페이지 조회 SQL. 더 있는지 알기 위해 한 행을 더 요청한다.
pub fn browse_sql(info: &TableInfo, request: &BrowseRequest) -> Result<SqlQuery, DbError> {
    request.validate(info)?;
    let mut params = Vec::new();
    let mut bind = |value: &Value, ty: ColumnType| {
        params.push(value.clone());
        format!("${}::{}", params.len(), ty.sql_name())
    };

    let mut conditions = Vec::new();
    for filter in &request.filters {
        let name = quote_ident(&filter.column)?;
        let ty = info.column(&filter.column).map_or(ColumnType::Text, |c| c.ty);
        conditions.push(match (filter.op, &filter.value) {
            (FilterOp::IsNull, _) => format!("{name} IS NULL"),
            (FilterOp::NotNull, _) => format!("{name} IS NOT NULL"),
            (_, None) => return Err(invalid("필터 값이 없습니다")),
            (FilterOp::Eq, Some(v)) => format!("{name} = {}", bind(v, ty)),
            (FilterOp::Ne, Some(v)) => format!("{name} <> {}", bind(v, ty)),
            (FilterOp::Lt, Some(v)) => format!("{name} < {}", bind(v, ty)),
            (FilterOp::Gt, Some(v)) => format!("{name} > {}", bind(v, ty)),
            // LIKE 와 달리 % 와 _ 를 특별하게 다루지 않는다.
            (FilterOp::Contains, Some(v)) => format!("strpos({name}, {}) > 0", bind(v, ty)),
        });
    }

    let key = info.key.iter().map(|k| quote_ident(k)).collect::<Result<Vec<_>, _>>()?;
    if let Some(after) = &request.after {
        let marks: Vec<_> = info
            .key
            .iter()
            .zip(after)
            .map(|(k, v)| bind(v, info.column(k).map_or(ColumnType::Text, |c| c.ty)))
            .collect();
        conditions.push(format!("({}) > ({})", key.join(", "), marks.join(", ")));
    }

    let columns =
        info.columns.iter().map(|c| quote_ident(&c.name)).collect::<Result<Vec<_>, _>>()?;
    let mut text = format!(
        "SELECT {} FROM {}.{}",
        columns.join(", "),
        quote_ident(&info.table.schema)?,
        quote_ident(&info.table.name)?
    );
    if !conditions.is_empty() {
        text.push_str(&format!(" WHERE {}", conditions.join(" AND ")));
    }
    if !key.is_empty() {
        text.push_str(&format!(" ORDER BY {}", key.join(", ")));
    }
    text.push_str(&format!(" LIMIT {}", request.limits.max_rows + 1));
    Ok(SqlQuery { text, params })
}
