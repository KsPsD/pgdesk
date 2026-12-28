//! 가짜 데이터. 네트워크나 파일을 쓰지 않는다. SQL 을 해석하지도 않는다.

use crate::{
    BrowseRequest, Column, ColumnType, DataSource, DbError, Limits, OpContext, Page, RowBuffer,
    SqlOutcome, TableInfo, TableRef, Value,
};
use std::thread::sleep;
use std::time::Duration;

struct FakeTable {
    info: TableInfo,
    rows: Vec<Vec<Value>>,
}

pub struct FakeSource {
    tables: Vec<FakeTable>,
}

fn column(name: &str, ty: ColumnType, nullable: bool) -> Column {
    Column { name: name.into(), ty, type_name: ty.sql_name().into(), nullable }
}

fn table(name: &str, columns: Vec<Column>, key: &[&str], rows: Vec<Vec<Value>>) -> FakeTable {
    FakeTable {
        info: TableInfo {
            table: TableRef { schema: "demo".into(), name: name.into() },
            columns,
            key: key.iter().map(ToString::to_string).collect(),
        },
        rows,
    }
}

impl Default for FakeSource {
    fn default() -> Self {
        let cities = ["가상시", "모의동", "예시읍"];
        let customers = (1..=2_500)
            .map(|i| {
                let city = match i % 4 {
                    0 => Value::Null,
                    n => Value::Text(cities[n as usize - 1].into()),
                };
                vec![
                    Value::Int(i),
                    Value::Text(format!("고객-{i:04}")),
                    city,
                    Value::Bool(i % 2 == 1),
                ]
            })
            .collect();
        let items = (1..=40)
            .flat_map(|order| (1..=3).map(move |line| (order, line)))
            .map(|(order, line)| {
                vec![Value::Int(order), Value::Int(line), Value::Text(format!("상품-{line}"))]
            })
            .collect();
        let events = (1..=30)
            .map(|i| {
                vec![Value::Text(format!("event-{}", i % 5)), Value::Text("모의\n기록".into())]
            })
            .collect();
        Self {
            tables: vec![
                table(
                    "customers",
                    vec![
                        column("id", ColumnType::Int8, false),
                        column("name", ColumnType::Text, false),
                        column("city", ColumnType::Text, true),
                        column("active", ColumnType::Bool, false),
                    ],
                    &["id"],
                    customers,
                ),
                table(
                    "events_without_key",
                    vec![
                        column("kind", ColumnType::Text, false),
                        column("note", ColumnType::Text, true),
                    ],
                    &[],
                    events,
                ),
                table(
                    "order_items",
                    vec![
                        column("order_id", ColumnType::Int8, false),
                        column("line_no", ColumnType::Int8, false),
                        column("product", ColumnType::Text, false),
                    ],
                    &["order_id", "line_no"],
                    items,
                ),
            ],
        }
    }
}

impl DataSource for FakeSource {
    fn tables(&mut self, ctx: &OpContext) -> Result<Vec<TableInfo>, DbError> {
        ctx.check()?;
        Ok(self.tables.iter().map(|t| t.info.clone()).collect())
    }

    fn browse(&mut self, request: &BrowseRequest, ctx: &OpContext) -> Result<Page, DbError> {
        let table = self
            .tables
            .iter()
            .find(|t| t.info.table == request.table)
            .ok_or_else(|| DbError::InvalidRequest("테이블을 찾을 수 없습니다".into()))?;
        request.validate(&table.info)?;
        let key = table.info.key_positions();
        let filters: Vec<_> = request
            .filters
            .iter()
            .filter_map(|f| {
                table.info.columns.iter().position(|c| c.name == f.column).map(|i| (i, f))
            })
            .collect();

        // 모의 행은 이미 키 순서대로 들어 있다.
        let mut buffer = RowBuffer::new(request.limits);
        for row in &table.rows {
            ctx.check()?;
            let after_cursor = request
                .after
                .as_ref()
                .is_none_or(|after| key.iter().map(|&i| &row[i]).gt(after.iter()));
            if after_cursor
                && filters.iter().all(|(i, f)| f.matches(&row[*i]))
                && !buffer.push(row.clone())
            {
                break;
            }
        }
        let (rows, stop) = buffer.finish();
        Ok(Page { columns: table.info.columns.clone(), key, rows, stop })
    }

    fn run_read_only(
        &mut self,
        sql: &str,
        limits: Limits,
        ctx: &OpContext,
    ) -> Result<SqlOutcome, DbError> {
        let server = |sqlstate: &str, message: &str| {
            Err(DbError::Server { sqlstate: sqlstate.into(), message: message.into() })
        };
        let count = match sql.trim().trim_end_matches(';').trim_end() {
            "select 1" => 1,
            "demo big" => 5_000,
            "demo slow" => loop {
                ctx.check()?;
                sleep(Duration::from_millis(2));
            },
            "demo error" => return server("42601", "모의 문법 오류"),
            "demo write" => return server("25006", "읽기 전용 트랜잭션에서는 쓸 수 없습니다"),
            "demo lost" => return Err(DbError::ConnectionLost),
            _ => {
                return Err(DbError::InvalidRequest(
                    "모의 데이터는 정해진 예시 문장만 실행합니다".into(),
                ));
            }
        };
        let mut buffer = RowBuffer::new(limits);
        for i in 1..=count {
            ctx.check()?;
            if !buffer.push(vec![Value::Int(i)]) {
                break;
            }
        }
        let (rows, stop) = buffer.finish();
        Ok(SqlOutcome { columns: vec![column("value", ColumnType::Int8, false)], rows, stop })
    }
}
