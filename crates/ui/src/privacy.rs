//! 프로덕션 화면에서 가릴 컬럼. 이름만 보고 어림하므로 실수를 막을 뿐 보안 장치는 아니다.

const PARTS: [&str; 24] = [
    "phone",
    "mobile",
    "email",
    "address",
    "addr",
    "birth",
    "password",
    "passwd",
    "secret",
    "token",
    "credential",
    "apikey",
    "nickname",
    "zipcode",
    "postcode",
    "postal",
    "이름",
    "성명",
    "전화",
    "휴대",
    "메일",
    "주소",
    "생일",
    "비밀번호",
];
const WORDS: [&str; 5] = ["tel", "ssn", "ip", "pw", "zip"];
const PEOPLE: [&str; 11] = [
    "customer",
    "member",
    "user",
    "buyer",
    "receiver",
    "recipient",
    "contact",
    "orderer",
    "real",
    "first",
    "last",
];

/// `clientIp` 를 `client_ip` 로 바꾼다.
fn snake(name: &str) -> String {
    let mut out = String::new();
    let mut lower = false;
    for c in name.chars() {
        if c.is_uppercase() && lower {
            out.push('_');
        }
        lower = c.is_lowercase();
        out.extend(c.to_lowercase());
    }
    out
}

/// `table` 은 `name` 이 사람 이름인지 어림하는 데만 쓴다. SQL 결과라면 SQL 전체를 넣는다.
pub fn is_private(table: &str, column: &str) -> bool {
    let (table, column) = (table.to_lowercase(), snake(column));
    let mut words = column.split(|c: char| !c.is_alphanumeric());
    let person = |text: &str| PEOPLE.iter().any(|p| text.contains(p));
    PARTS.iter().any(|p| column.replace('_', "").contains(p))
        || words.any(|w| WORDS.contains(&w))
        || column.contains("name")
            && (person(&column) || column == "name" && person(&table) || column == "fullname")
}

#[cfg(test)]
mod tests {
    use super::is_private;

    #[test]
    fn contact_details_and_secrets_are_private_but_ordinary_columns_are_not() {
        for (table, column) in [
            ("orders", "receiver_name"),
            ("customers", "name"),
            ("shop", "Cell_Phone"),
            ("x", "email"),
            ("x", "home_address1"),
            ("x", "access_token"),
            ("x", "api_key"),
            ("x", "tel"),
            ("x", "birthday"),
            ("x", "zip_code"),
            ("x", "clientIp"),
            ("x", "nickname"),
            ("x", "휴대전화"),
            ("select name from customers", "name"),
        ] {
            assert!(is_private(table, column), "{table}.{column}");
        }
        for (table, column) in [
            ("campaign", "name"),
            ("customers", "id"),
            ("customers", "shop_id"),
            ("x", "status"),
            ("x", "hotel"),
            ("x", "description"),
            ("user_file", "filename"),
            ("x", "created_at"),
        ] {
            assert!(!is_private(table, column), "{table}.{column}");
        }
    }
}
