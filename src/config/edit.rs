use super::{Config, PluginSpec, parse_config};
use anyhow::{Context, Result};
use std::collections::HashMap;
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

fn update(existing: &mut dyn TableLike, desired: &Table) -> Result<()> {
    let removed = existing
        .iter()
        .filter(|(key, _)| !desired.contains_key(key))
        .map(|(key, _)| key.to_owned())
        .collect::<Vec<_>>();
    let is_selector = |key: &str| matches!(key, "version" | "branch" | "tag" | "commit");
    let mut selector_style = None;
    for key in removed {
        if is_selector(&key)
            && let Some(k) = existing.key(&key)
            && let Some(value) = existing.get(&key).and_then(Item::as_value)
        {
            selector_style = Some((k.leaf_decor().clone(), value.decor().clone()));
        }
        existing.remove(&key);
    }
    for (key, item) in desired {
        if let Some(old) = existing.get_mut(key) {
            if old.as_str() != item.as_str() || old.as_bool() != item.as_bool() {
                let mut value = item.as_value().context("Expected a plugin field")?.clone();
                *value.decor_mut() = old
                    .as_value()
                    .context("Expected a plugin field")?
                    .decor()
                    .clone();
                *old = Item::Value(value);
            }
        } else {
            existing.insert(key, item.clone());
            if is_selector(key)
                && let Some((key_decor, value_decor)) = selector_style.take()
            {
                *existing
                    .key_mut(key)
                    .context("Missing plugin key")?
                    .leaf_decor_mut() = key_decor;
                *existing
                    .get_mut(key)
                    .and_then(Item::as_value_mut)
                    .context("Missing plugin selector")?
                    .decor_mut() = value_decor;
            }
        }
    }
    Ok(())
}

fn key(plugin: &PluginSpec) -> Result<String> {
    Ok(plugin.get_plugin_repo()?.as_str())
}

pub(super) fn render(path: &std::path::Path, original: &str, config: &Config) -> Result<String> {
    let before = super::parse_file(path, original)?;
    if &before == config {
        return Ok(original.to_owned());
    }
    let prefix_len = original
        .split_inclusive('\n')
        .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
        .map(str::len)
        .sum();
    let (header, body) = original.split_at(prefix_len);
    let mut doc = body.parse::<DocumentMut>().map_err(|err| {
        let offset = err.span().map(|span| prefix_len + span.start);
        crate::utils::invalid_toml(path, original, offset, super::CONFIG_HINT)
    })?;
    let mut indices = HashMap::new();
    for (index, plugin) in before.plugins.iter().flatten().enumerate() {
        indices.insert(key(plugin)?, index);
    }
    let mut edits = Vec::new();
    for plugin in config.plugins.iter().flatten() {
        let index = indices.get(&key(plugin)?).copied();
        let table = toml::to_string(plugin)?
            .parse::<DocumentMut>()?
            .into_table();
        edits.push((index, table));
    }

    if config.plugins.is_none() {
        doc.remove("plugins");
    } else {
        match doc.get_mut("plugins") {
            Some(Item::Value(Value::Array(array))) => {
                let old = array.clone();
                array.clear();
                for (index, table) in edits {
                    if let Some(value) = index.and_then(|i| old.get(i)) {
                        let mut value = value.clone();
                        update(
                            value
                                .as_inline_table_mut()
                                .context("Expected an inline plugin table")?,
                            &table,
                        )?;
                        array.push_formatted(value);
                    } else {
                        array.push(table.into_inline_table());
                    }
                }
            }
            Some(Item::ArrayOfTables(entries)) if !edits.is_empty() => {
                let old = entries.clone();
                entries.clear();
                for (index, table) in edits {
                    let mut row = if let Some(previous) = index.and_then(|i| old.get(i)) {
                        let mut row = previous.clone();
                        update(&mut row, &table)?;
                        row
                    } else {
                        table
                    };
                    row.set_position(None);
                    entries.push(row);
                }
            }
            _ if edits.is_empty() => doc["plugins"] = toml_edit::value(Array::new()),
            _ => doc = toml::to_string(config)?.parse()?,
        }
    }
    let separator = if !header.is_empty() && !header.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let mut updated = format!("{separator}{doc}");
    if body.contains("\r\n") && !body.replace("\r\n", "").contains('\n') {
        updated = updated.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if !body.is_empty() && !body.ends_with('\n') {
        updated.truncate(updated.trim_end_matches(['\r', '\n']).len());
    }
    let text = format!("{header}{updated}");
    if parse_config(&text).as_ref().ok() != Some(config) {
        anyhow::bail!("Edited pez.toml did not match the requested configuration");
    }
    Ok(text)
}
