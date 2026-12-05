use std::path::Path;

use diesel::{
    QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{Binary, Integer},
};

use super::{
    HOT_CUE_COUNT, Result, invalid,
    metadata::table_exists,
    sqlite::{open_read_only, write_catalog},
};

pub(crate) const DEFAULT_ORDER: [u8; HOT_CUE_COUNT] = [0, 1, 2, 3, 4, 5, 6, 7];
pub(crate) type PadOrders = [[u8; HOT_CUE_COUNT]; 2];

#[derive(Clone, Copy)]
pub(crate) enum Layout {
    Jump = 0,
    Loop = 1,
}

pub(crate) fn read(path: &Path) -> Result<PadOrders> {
    if !path.try_exists()? {
        return Ok([DEFAULT_ORDER; 2]);
    }
    read_orders(&mut open_read_only(path)?)
}

fn read_orders(connection: &mut SqliteConnection) -> Result<PadOrders> {
    let mut orders = [DEFAULT_ORDER; 2];
    if !table_exists(connection, "performance_pad_order")? {
        return Ok(orders);
    }
    #[derive(QueryableByName)]
    struct StoredOrder {
        #[diesel(sql_type = Integer)]
        mode: i32,
        #[diesel(sql_type = Binary)]
        pad_order: Vec<u8>,
    }
    for stored in sql_query("SELECT mode, pad_order FROM performance_pad_order")
        .load::<StoredOrder>(connection)?
    {
        let order = orders
            .get_mut(usize::try_from(stored.mode)?)
            .ok_or_else(|| invalid("Invalid pad mode in catalog"))?;
        let decoded: [u8; HOT_CUE_COUNT] = stored
            .pad_order
            .try_into()
            .map_err(|_| invalid("Invalid pad order in catalog"))?;
        let mut sorted = decoded;
        sorted.sort_unstable();
        if sorted != DEFAULT_ORDER {
            return Err(invalid("Invalid pad order in catalog").into());
        }
        *order = decoded;
    }
    Ok(orders)
}

pub(crate) fn swap(path: &Path, layout: Layout, first: usize, second: usize) -> Result<PadOrders> {
    if first >= HOT_CUE_COUNT || second >= HOT_CUE_COUNT {
        return Err(invalid("Choose two pads to swap").into());
    }
    write_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS performance_pad_order (
                 mode INTEGER PRIMARY KEY CHECK (mode IN (0, 1)),
                 pad_order BLOB NOT NULL CHECK (length(pad_order) = 8)
             )",
        )?;
        let mut orders = read_orders(connection)?;
        let order = &mut orders[layout as usize];
        order.swap(first, second);
        sql_query(
            "INSERT INTO performance_pad_order (mode, pad_order) VALUES (?, ?)
             ON CONFLICT(mode) DO UPDATE SET pad_order = excluded.pad_order",
        )
        .bind::<Integer, _>(layout as i32)
        .bind::<Binary, _>(order.as_slice())
        .execute(connection)?;
        Ok(orders)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_persist_across_catalog_reopens_and_keep_modes_independent() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let path = temporary.path().join("Pads.sqlite");
        assert_eq!(read(&path)?, [DEFAULT_ORDER; 2]);
        crate::create_native_playlist(&path, "Local")?;
        swap(&path, Layout::Jump, 0, 5)?;
        swap(&path, Layout::Loop, 1, 7)?;
        let mut jump = DEFAULT_ORDER;
        jump.swap(0, 5);
        let mut looping = DEFAULT_ORDER;
        looping.swap(1, 7);
        assert_eq!(read(&path)?, [jump, looping]);
        assert!(swap(&path, Layout::Jump, 8, 0).is_err());
        assert_eq!(read(&path)?, [jump, looping]);
        Ok(())
    }
}
