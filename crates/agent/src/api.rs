use crate::log::Log;
use pgdesk_core::{
    BrowseRequest, Client, Column, ColumnType, Command, DbError, Filter, FilterOp, Limits, Output,
    Side, Sort, Stop, TableInfo, TableRef, Value, browse_sql, compare, cost, is_private,
    lacks_details, parse_value, slow_reason,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use std::time::Duration;

/// JSON 숫자를 double 로 읽는 쪽에서도 정확한 가장 큰 정수.
const SAFE_INT: i64 = (1 << 53) - 1;
const HARD_MAX_CELL_BYTES: usize = 1024 * 1024;
/// 검색과 비교가 돌려주는 테이블 수.
const MAX_TABLES: usize = 100;

fn max_rows() -> usize {
    100
}
fn max_bytes() -> usize {
    64 * 1024
}
fn max_cell_bytes() -> usize {
    4 * 1024
}
fn timeout_ms() -> u64 {
    10_000
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TablesArgs {
    #[serde(default)]
    pub schema: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescribeArgs {
    pub schema: String,
    pub table: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchArgs {
    pub text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SortArg {
    pub column: String,
    #[serde(default)]
    pub desc: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterArg {
    pub column: String,
    pub op: String,
    #[serde(default)]
    pub value: Option<Json>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowseArgs {
    pub schema: String,
    pub table: String,
    #[serde(default)]
    pub filters: Vec<FilterArg>,
    #[serde(default)]
    pub sort: Option<SortArg>,
    #[serde(default)]
    pub after: Option<Vec<Json>>,
    #[serde(default = "max_rows")]
    pub max_rows: usize,
    #[serde(default = "max_bytes")]
    pub max_bytes: usize,
    #[serde(default = "max_cell_bytes")]
    pub max_cell_bytes: usize,
    #[serde(default = "timeout_ms")]
    pub timeout_ms: u64,
    /// 실행하지 않고 만들어질 SQL 만 돌려준다.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlArgs {
    pub sql: String,
    #[serde(default = "max_rows")]
    pub max_rows: usize,
    #[serde(default = "max_bytes")]
    pub max_bytes: usize,
    #[serde(default = "max_cell_bytes")]
    pub max_cell_bytes: usize,
    #[serde(default = "timeout_ms")]
    pub timeout_ms: u64,
}

fn invalid(message: &str) -> DbError {
    DbError::InvalidRequest(message.into())
}

/// 어떤 필드가 문제인지는 알려 주되 받은 값은 되풀이하지 않는다.
pub fn parse_args<T: DeserializeOwned>(args: Json) -> Result<T, DbError> {
    serde_json::from_value(args).map_err(|error| {
        let text = error.to_string();
        if text.starts_with("missing field") {
            DbError::InvalidRequest(format!("필요한 인자가 없습니다 ({text})"))
        } else if text.starts_with("unknown field") {
            let expected = text.split_once("expected").map_or("", |(_, names)| names.trim());
            DbError::InvalidRequest(format!("모르는 인자가 있습니다. 가능한 인자: {expected}"))
        } else {
            invalid("인자 형식이 스키마와 맞지 않습니다")
        }
    })
}

/// 성공과 실패가 같은 모양이라 에이전트는 `ok` 만 먼저 보면 된다.
pub fn envelope(source: Option<&str>, result: &Result<Json, DbError>) -> Json {
    match result {
        Ok(data) => json!({ "ok": true, "source": source, "data": data }),
        Err(error) => {
            let mut body = json!({ "code": error.code(), "message": error.to_string() });
            if let DbError::Server { sqlstate, .. } = error {
                body["sqlstate"] = json!(sqlstate);
            }
            json!({ "ok": false, "source": source, "error": body })
        }
    }
}

pub struct Api {
    source: String,
    client: Client,
    production: bool,
    log: Log,
}

impl Api {
    pub fn new(source: String, client: Client, production: bool) -> Self {
        // 모의 데이터를 물은 것은 남길 필요가 없다.
        let log = if source == "demo" { Log::none() } else { Log::open() };
        Self { source, client, production, log }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn close(&self) {
        self.client.close();
    }

    async fn catalog(&self, timeout: Duration) -> Result<Vec<TableInfo>, DbError> {
        match self.client.call(Command::Tables, timeout).await? {
            Output::Tables(tables) => Ok(tables),
            _ => Err(DbError::Internal),
        }
    }

    fn record(&self, tool: &str, detail: &str) {
        self.log.add(&self.source, tool, detail);
    }

    pub async fn tables(&self, args: TablesArgs) -> Result<Json, DbError> {
        self.record("tables", args.schema.as_deref().unwrap_or_default());
        let tables: Vec<_> = self
            .catalog(Duration::from_millis(timeout_ms()))
            .await?
            .iter()
            .filter(|t| args.schema.as_ref().is_none_or(|s| *s == t.table.schema))
            .map(|t| {
                json!({
                    "schema": t.table.schema,
                    "table": t.table.name,
                    "key": t.key,
                    "column_count": t.columns.len(),
                })
            })
            .collect();
        Ok(json!({ "tables": tables }))
    }

    pub async fn describe(&self, args: DescribeArgs) -> Result<Json, DbError> {
        self.record("describe", &format!("{}.{}", args.schema, args.table));
        let tables = self.catalog(Duration::from_millis(timeout_ms())).await?;
        let info = find(&tables, args.schema, args.table)?;
        let referenced_by: Vec<_> = tables
            .iter()
            .flat_map(|t| t.links.iter().map(move |l| (t, l)))
            .filter(|(_, l)| l.to == info.table)
            .map(|(t, l)| {
                json!({
                    "schema": t.table.schema,
                    "table": t.table.name,
                    "columns": l.columns,
                    "to_columns": l.to_columns,
                })
            })
            .collect();
        Ok(json!({
            "schema": info.table.schema,
            "table": info.table.name,
            "key": info.key,
            "approx_rows": info.rows,
            "indexed": info.indexed,
            "references": info.links.iter().map(|l| json!({
                "columns": l.columns,
                "schema": l.to.schema,
                "table": l.to.name,
                "to_columns": l.to_columns,
            })).collect::<Vec<_>>(),
            "referenced_by": referenced_by,
            "columns": columns_json(&info.columns),
        }))
    }

    /// 이름에 `text` 가 든 테이블과 컬럼. 이름이 맞은 테이블이 먼저 온다.
    pub async fn search(&self, args: SearchArgs) -> Result<Json, DbError> {
        self.record("search", &args.text);
        let text = args.text.trim().to_lowercase();
        if text.is_empty() {
            return Err(invalid("찾을 글자를 넣으세요"));
        }
        let hit = |name: &str| name.to_lowercase().contains(&text);
        let tables = self.catalog(Duration::from_millis(timeout_ms())).await?;
        let mut found: Vec<_> = tables
            .iter()
            .filter_map(|t| {
                let columns: Vec<_> =
                    t.columns.iter().map(|c| c.name.as_str()).filter(|n| hit(n)).collect();
                let named = hit(&t.table.to_string());
                (named || !columns.is_empty()).then_some((!named, t, columns))
            })
            .collect();
        found.sort_by_key(|(other, ..)| *other);
        let total = found.len();
        let matches: Vec<_> = found
            .into_iter()
            .take(MAX_TABLES)
            .map(|(_, t, columns)| {
                json!({
                    "schema": t.table.schema,
                    "table": t.table.name,
                    "approx_rows": t.rows,
                    "matched_columns": columns,
                })
            })
            .collect();
        Ok(json!({ "matches": matches, "total": total, "truncated": total > MAX_TABLES }))
    }

    /// 두 연결의 스키마 차이. 테이블 안의 데이터는 읽지 않는다.
    pub async fn compare(&self, other: &Self) -> Result<Json, DbError> {
        self.record("compare", &other.source);
        other.record("compare", &self.source);
        let timeout = Duration::from_millis(timeout_ms());
        let (left, right) = tokio::try_join!(self.catalog(timeout), other.catalog(timeout))?;
        let diff = compare(&left, &right);
        let tables: Vec<_> = diff
            .iter()
            .take(MAX_TABLES)
            .map(|d| {
                let changes: Vec<_> = d
                    .changes
                    .iter()
                    .map(|c| json!({ "what": c.what, "left": c.left, "right": c.right }))
                    .collect();
                json!({
                    "schema": d.table.schema,
                    "table": d.table.name,
                    "only_in": d.only.map(|s| match s {
                        Side::Left => &self.source,
                        Side::Right => &other.source,
                    }),
                    "changes": changes,
                })
            })
            .collect();
        Ok(json!({
            "left": self.source,
            "right": other.source,
            "differences": tables,
            "indexes_and_foreign_keys_compared": !lacks_details(&left) && !lacks_details(&right),
            "total": diff.len(),
            "truncated": diff.len() > MAX_TABLES,
        }))
    }

    pub async fn browse(&self, args: BrowseArgs) -> Result<Json, DbError> {
        self.record("browse", &asked(&args));
        check_cell_limit(args.max_cell_bytes)?;
        let timeout = Duration::from_millis(args.timeout_ms);
        let info = find(&self.catalog(timeout).await?, args.schema, args.table)?.clone();
        let filters =
            args.filters.into_iter().map(|f| filter(&info, f)).collect::<Result<_, _>>()?;
        let mut request = BrowseRequest {
            table: info.table.clone(),
            filters,
            sort: args.sort.map(|s| Sort { column: s.column, desc: s.desc }),
            after: None,
            limits: Limits { max_rows: args.max_rows, max_bytes: args.max_bytes },
        };
        request.validate(&info)?;
        request.after = args.after.map(|after| cursor(&info, &request, &after)).transpose()?;
        if args.dry_run {
            let query = browse_sql(&info, &request)?;
            let params: Vec<_> = query.params.iter().map(value_json).collect();
            return Ok(json!({
                "executed": false,
                "sql": query.text,
                "params": params,
                "may_be_slow": slow_reason(&info, &request),
            }));
        }
        let Output::Page(page) = self.client.call(Command::Browse(request), timeout).await? else {
            return Err(DbError::Internal);
        };
        let next = page.next_cursor().map(|c| c.iter().map(value_json).collect::<Vec<_>>());
        let mut data = rows_json(&page.columns, &page.rows, page.stop, args.max_cell_bytes);
        data["next_after"] = json!(next);
        Ok(data)
    }

    pub async fn sql(&self, args: SqlArgs) -> Result<Json, DbError> {
        self.record("sql", &args.sql);
        check_cell_limit(args.max_cell_bytes)?;
        let limits = Limits { max_rows: args.max_rows, max_bytes: args.max_bytes };
        if self.production {
            let plan = self.client.call(cost::plan(&args.sql), cost::TIMEOUT).await;
            if let Some(reason) = cost::judge(plan, &args.sql, args.max_rows)? {
                return Err(DbError::InvalidRequest(format!(
                    "{reason} 프로덕션이라 실행하지 않았습니다. 조건을 좁히거나 사람이 화면에서 실행하세요"
                )));
            }
        }
        let command = Command::Sql { text: args.sql, limits };
        match self.client.call(command, Duration::from_millis(args.timeout_ms)).await? {
            Output::Sql(out) => {
                Ok(rows_json(&out.columns, &out.rows, out.stop, args.max_cell_bytes))
            }
            _ => Err(DbError::Internal),
        }
    }
}

fn find(tables: &[TableInfo], schema: String, name: String) -> Result<&TableInfo, DbError> {
    let wanted = TableRef { schema, name };
    tables
        .iter()
        .find(|t| t.table == wanted)
        .ok_or_else(|| invalid("테이블을 찾을 수 없습니다. 테이블 목록을 먼저 확인하세요"))
}

/// 기록에 남길 한 줄. 고객 정보로 보이는 컬럼의 값은 적지 않는다.
fn asked(args: &BrowseArgs) -> String {
    let mut line = format!("{}.{}", args.schema, args.table);
    for f in &args.filters {
        let value = match &f.value {
            None => String::new(),
            Some(_) if is_private(&args.table, &f.column) => " •••".into(),
            Some(value) => format!(" {value}"),
        };
        line.push_str(&format!(" [{} {}{value}]", f.column, f.op));
    }
    if let Some(sort) = &args.sort {
        line.push_str(&format!(
            " 정렬 {}{}",
            sort.column,
            if sort.desc { " 내림차순" } else { "" }
        ));
    }
    if args.dry_run {
        line.push_str(" (실행 안 함)");
    }
    line
}

fn check_cell_limit(bytes: usize) -> Result<(), DbError> {
    if (1..=HARD_MAX_CELL_BYTES).contains(&bytes) {
        Ok(())
    } else {
        Err(invalid("셀 바이트 한도가 허용 범위를 벗어났습니다"))
    }
}

fn typed(ty: ColumnType, value: &Json) -> Result<Value, DbError> {
    match (ty, value) {
        (ColumnType::Bool, Json::Bool(b)) => Ok(Value::Bool(*b)),
        (ColumnType::Int8, Json::Number(n)) => {
            n.as_i64().map(Value::Int).ok_or_else(|| invalid("정수 값이 필요합니다"))
        }
        // 큰 정수는 문자열로 내보내므로 문자열로도 받는다.
        (ColumnType::Int8 | ColumnType::Text | ColumnType::Other, Json::String(s)) => {
            parse_value(ty, s)
        }
        (ColumnType::Other, Json::Number(n)) => Ok(Value::Text(n.to_string())),
        _ => Err(invalid("값이 컬럼 형식과 맞지 않습니다")),
    }
}

fn filter(info: &TableInfo, arg: FilterArg) -> Result<Filter, DbError> {
    let op = FilterOp::parse(&arg.op)
        .ok_or_else(|| invalid("필터 연산은 eq, ne, lt, gt, contains, is_null, not_null 입니다"))?;
    let column = info.column(&arg.column).ok_or_else(|| invalid("필터에 없는 컬럼이 있습니다"))?;
    let value = arg.value.map(|v| typed(column.ty, &v)).transpose()?;
    Ok(Filter { column: arg.column, op, value })
}

fn cursor(
    info: &TableInfo,
    request: &BrowseRequest,
    after: &[Json],
) -> Result<Vec<Value>, DbError> {
    let order = request.order(info);
    if after.len() != order.len() {
        return Err(invalid("after 에는 직전 결과의 next_after 를 그대로 넣으세요"));
    }
    order
        .iter()
        .zip(after)
        .map(|(k, v)| match v {
            // 정렬한 컬럼은 NULL 일 수 있다. 키가 NULL 이면 validate 가 거절한다.
            Json::Null => Ok(Value::Null),
            v => typed(info.column(k).ok_or(DbError::Internal)?.ty, v),
        })
        .collect()
}

fn value_json(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) if (-SAFE_INT..=SAFE_INT).contains(i) => json!(i),
        Value::Int(i) => json!(i.to_string()),
        Value::Text(s) => json!(s),
    }
}

fn columns_json(columns: &[Column]) -> Vec<Json> {
    columns
        .iter()
        .map(|c| json!({ "name": c.name, "type": c.type_name, "nullable": c.nullable }))
        .collect()
}

fn rows_json(columns: &[Column], rows: &[Vec<Value>], stop: Option<Stop>, max_cell: usize) -> Json {
    let mut clipped = Vec::new();
    let out: Vec<Vec<Json>> = rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            row.iter()
                .enumerate()
                .map(|(c, value)| match value {
                    Value::Text(s) if s.len() > max_cell => {
                        clipped.push(json!({ "row": r, "column": c, "bytes": s.len() }));
                        json!(s[..s.floor_char_boundary(max_cell)])
                    }
                    other => value_json(other),
                })
                .collect()
        })
        .collect();
    json!({
        "columns": columns_json(columns),
        "rows": out,
        "row_count": rows.len(),
        "truncated_by": stop.map(|s| match s { Stop::Rows => "rows", Stop::Bytes => "bytes" }),
        "clipped_cells": clipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_cells_are_clipped_on_a_char_boundary_and_reported() {
        let columns = [Column {
            name: "t".into(),
            ty: ColumnType::Text,
            type_name: "text".into(),
            nullable: false,
        }];
        let data = rows_json(&columns, &[vec![Value::Text("가나다".into())]], None, 4);
        assert_eq!(data["rows"], json!([["가"]]));
        assert_eq!(data["clipped_cells"], json!([{ "row": 0, "column": 0, "bytes": 9 }]));
    }

    #[tokio::test]
    async fn costly_sql_is_refused_on_production() {
        let api = |production| {
            Api::new("demo".into(), Client::new(pgdesk_core::fake::FakeSource::default), production)
        };
        let sql = |text: &str| parse_args::<SqlArgs>(json!({ "sql": text })).unwrap();
        assert!(api(false).sql(sql("demo big")).await.is_ok());
        assert!(api(true).sql(sql("select 1")).await.is_ok());
        let refused = api(true).sql(sql("demo big")).await.unwrap_err();
        assert!(refused.to_string().contains("실행하지 않았습니다"));
    }

    #[test]
    fn the_log_keeps_the_question_without_private_values() {
        let args = json!({ "schema": "s", "table": "orders", "sort": { "column": "id", "desc": true },
            "filters": [{ "column": "phone", "op": "eq", "value": "010-1" },
                { "column": "id", "op": "gt", "value": 7 }] });
        let line = asked(&parse_args(args).unwrap());
        assert_eq!(line, "s.orders [phone eq •••] [id gt 7] 정렬 id 내림차순");
    }

    #[test]
    fn big_integers_survive_a_round_trip() {
        for i in [i64::MIN, -1, SAFE_INT, SAFE_INT + 1, i64::MAX] {
            assert_eq!(typed(ColumnType::Int8, &value_json(&Value::Int(i))), Ok(Value::Int(i)));
        }
        assert!(value_json(&Value::Int(i64::MAX)).is_string());
    }
}
