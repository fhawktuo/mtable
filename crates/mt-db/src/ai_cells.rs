use crate::error::db_error;
use mt_core::{
    AppError,
    record::{Record, TableSchema},
    text_format::{TextFormat, text_format_of},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub model_id: Uuid,
    pub inputs: Vec<Uuid>,
    pub prompt: String,
}

pub fn input(
    config: &Config,
    schema: &TableSchema,
    record: &Record,
    target: Uuid,
) -> Result<Value, AppError> {
    let invalid =
        || mt_core::field::invalid("inputs", "请填写提示并选择 1–16 个不同的可读原值字段");
    if config.prompt.trim().is_empty()
        || config.prompt.len() > 4096
        || config.inputs.is_empty()
        || config.inputs.len() > 16
        || config.inputs.iter().collect::<HashSet<_>>().len() != config.inputs.len()
    {
        return Err(invalid());
    }
    Ok(Value::Object(
        config
            .inputs
            .iter()
            .map(|id| {
                let field = schema
                    .get(*id)
                    .filter(|field| field.model_input() && *id != target)
                    .ok_or_else(invalid)?;
                Ok((field.name.clone(), record.data[id.to_string()].clone()))
            })
            .collect::<Result<Map<_, _>, AppError>>()?,
    ))
}

fn digest(schema: &TableSchema, record: &Record, target: Uuid, ids: &[Uuid]) -> Option<Vec<u8>> {
    let values: Vec<_> = ids
        .iter()
        .map(|id| {
            let field = schema.get(*id).filter(|field| field.model_input())?;
            Some(json!([id, field.name, record.data[id.to_string()]]))
        })
        .collect::<Option<_>>()?;
    Some(
        Sha256::digest(
            json!([values, record.data[target.to_string()]])
                .to_string()
                .as_bytes(),
        )
        .to_vec(),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellState {
    pub config: Option<Config>,
    pub stale: bool,
}

pub async fn state(
    pool: &PgPool,
    schema: &TableSchema,
    record: &Record,
) -> Result<BTreeMap<Uuid, CellState>, AppError> {
    let fields: Vec<_> = schema
        .fields
        .iter()
        .filter(|f| text_format_of(f.ty, &f.options) == TextFormat::Ai)
        .map(|f| f.id)
        .collect();
    if fields.is_empty() {
        return Ok(BTreeMap::new());
    }
    type StateRow = (Uuid, Option<Value>, Option<Vec<Uuid>>, Option<Vec<u8>>);
    let rows = sqlx::query_as::<_, StateRow>(
        "SELECT f.id,p.config,c.input_ids,c.digest FROM unnest($1::uuid[]) AS f(id)
         LEFT JOIN mt_meta.ai_field_preset p ON p.field_id=f.id
         LEFT JOIN mt_data.ai_cell_input c ON c.field_id=f.id AND c.record_id=$2",
    )
    .bind(&fields)
    .bind(record.id)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    rows.into_iter()
        .map(|(id, config, inputs, stored)| {
            let stale = !record.data[id.to_string()].is_null()
                && match (inputs, stored) {
                    (Some(ids), Some(stored)) => {
                        digest(schema, record, id, &ids).as_deref() != Some(&stored)
                    }
                    _ => true,
                };
            let config = config
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| AppError::internal("AI 字段配置不可用").with_source(e))?;
            Ok((id, CellState { config, stale }))
        })
        .collect()
}

pub(crate) async fn save(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    record: &Record,
    target: Uuid,
    config: &Config,
    remember: bool,
) -> Result<(), AppError> {
    let digest = digest(schema, record, target, &config.inputs)
        .ok_or_else(|| AppError::internal("无法记录 AI 输入版本"))?;
    sqlx::query("INSERT INTO mt_data.ai_cell_input(record_id,field_id,input_ids,digest) VALUES($1,$2,$3,$4)
        ON CONFLICT(record_id,field_id) DO UPDATE SET input_ids=excluded.input_ids,digest=excluded.digest")
        .bind(record.id).bind(target).bind(&config.inputs).bind(digest)
        .execute(&mut **tx).await.map_err(db_error)?;
    if remember {
        sqlx::query(
            "INSERT INTO mt_meta.ai_field_preset(field_id,config) VALUES($1,$2)
            ON CONFLICT(field_id) DO UPDATE SET config=excluded.config",
        )
        .bind(target)
        .bind(json!(config))
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    Ok(())
}
