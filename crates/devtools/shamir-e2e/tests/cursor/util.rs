//! Client-side field dictionary for the field-id wire: mirrors the repo's
//! published field ids into a `LocalFieldDictionary` so textual field
//! spellings lower to the numeric ids the engine expects.

use std::rc::Rc;

use shamir_client::builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_client::Client;
use shamir_query_types::read::FieldId;

pub async fn field_dict(
    client: &Client,
    db: &str,
    repo: &str,
    names: &[&str],
) -> Rc<dyn FieldResolver> {
    // Cold bootstrap: op-60 dump first delivers the Inc the op-61 touch is
    // fenced on (field-id-wire §B.2/§B.4).
    client
        .dump_repo(db, repo)
        .await
        .expect("interner bootstrap dump must succeed");
    let mappings = client
        .touch_fields(db, repo, names)
        .await
        .expect("interner touch must succeed");
    let mut dict = LocalFieldDictionary::new();
    for (name, raw) in mappings {
        let id = FieldId::new(raw).expect("interner issued a zero id");
        dict.touch(&name, id).expect("dictionary touch");
    }
    Rc::new(dict)
}
