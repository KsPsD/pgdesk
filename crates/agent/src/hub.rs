use crate::Api;
use pgdesk_core::{Client, DbError};
use pgdesk_postgres::Connection;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// 연 때의 설정과 함께 둔다. 모의 데이터는 설정이 없다.
type Opened = HashMap<String, (Option<Connection>, Arc<Api>)>;

/// MCP 서버가 여는 연결들.
pub enum Hub {
    /// 처음에 정한 연결 하나.
    One(Arc<Api>),
    /// 요청마다 고른다. 처음 고를 때 연다.
    All(Mutex<Opened>),
}

/// CLI 와 MCP 에 열어도 되는 연결인지 지금 설정으로 확인한다.
fn allowed(name: &str) -> Result<Option<Connection>, DbError> {
    match name {
        "demo" => Ok(None),
        name => Connection::load(name)?.for_agents().map(Some),
    }
}

fn connect(name: &str, connection: Option<Connection>) -> Arc<Api> {
    let production = connection.as_ref().is_some_and(|c| c.production);
    let client = Client::new(pgdesk_postgres::source(connection));
    Arc::new(Api::new(name.into(), client, production))
}

/// `demo` 는 모의 데이터다.
pub fn open(name: &str) -> Result<Arc<Api>, DbError> {
    Ok(connect(name, allowed(name)?))
}

impl Hub {
    pub fn all() -> Self {
        Self::All(Mutex::default())
    }

    pub fn is_all(&self) -> bool {
        matches!(self, Self::All(_))
    }

    /// `All` 이면 `connection` 인자를 빼내 고른다.
    pub fn pick(&self, args: &mut Json) -> Result<Arc<Api>, DbError> {
        match self {
            Self::One(api) => Ok(Arc::clone(api)),
            Self::All(_) => self.named(args, "connection"),
        }
    }

    pub fn named(&self, args: &mut Json, field: &str) -> Result<Arc<Api>, DbError> {
        let Self::All(opened) = self else { return Err(DbError::Internal) };
        let name = args.as_object_mut().and_then(|a| a.remove(field));
        let name = name.as_ref().and_then(Json::as_str).ok_or_else(|| {
            DbError::InvalidRequest(format!(
                "{field} 에 연결 이름을 넣으세요. list_connections 로 볼 수 있습니다"
            ))
        })?;
        let mut opened = opened.lock().unwrap_or_else(PoisonError::into_inner);
        // 켜 둔 동안 설정에서 막았거나 고쳤으면 예전 연결을 쓰지 않는다.
        let now = allowed(name);
        if let (Ok(now), Some((then, api))) = (&now, opened.get(name))
            && now == then
        {
            return Ok(Arc::clone(api));
        }
        if let Some((_, old)) = opened.remove(name) {
            old.close();
        }
        let now = now?;
        let api = connect(name, now.clone());
        opened.insert(name.into(), (now, Arc::clone(&api)));
        Ok(api)
    }

    /// 에이전트에 막힌 연결은 이름도 알리지 않는다.
    pub fn connections() -> Json {
        let open = |name: &String| Connection::load(name).is_ok_and(|c| c.for_agents().is_ok());
        let names = Connection::names().into_iter().filter(|(name, _)| open(name));
        let mut all = vec![json!({ "connection": "demo", "production": false })];
        all.extend(names.map(|(name, p)| json!({ "connection": name, "production": p })));
        json!({ "connections": all })
    }

    pub fn close(&self) {
        match self {
            Self::One(api) => api.close(),
            Self::All(opened) => opened
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
                .for_each(|(_, api)| api.close()),
        }
    }
}
