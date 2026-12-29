//! 프로덕션 화면에서 가릴 컬럼. 이름만 보고 어림하므로 실수를 막을 뿐 보안 장치는 아니다.

const PARTS: [&str; 13] = [
    "phone",
    "mobile",
    "cellphone",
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
];
const WORDS: [&str; 5] = ["tel", "ssn", "ip", "pw", "zipcode"];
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

pub fn is_private(table: &str, column: &str) -> bool {
    let (table, column) = (table.to_lowercase(), column.to_lowercase());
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
