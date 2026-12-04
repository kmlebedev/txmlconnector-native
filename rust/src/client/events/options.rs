//! Port of `events_options.go`: option RQ_MAIN records (options.md, S on production
//! 2026-11-05). The DLL collects R_FAMILY 0x6f per underlying and renders one
//! `<option_families>` on R_END_OF_FAMILIES 0x70; R_STRIKES 0x78 renders one
//! `<family_strikes>` once its final byte is set.

use super::super::State;
use crate::Result;
use crate::model::{
    EndOfFamily, Event, OptionFamilies, OptionFamily, OptionStrikes, Strike, Symbol, family_date,
};
use crate::records;

impl State {
    /// The stable symbol of a secid through the catalog (default pit board); empty when
    /// unknown.
    fn symbol_by_sec_id(&self, sec_id: u16) -> Symbol {
        let Some(cat) = self.catalog.as_ref() else {
            return Symbol::default();
        };
        let Some(sec) = cat.security(sec_id) else {
            return Symbol::default();
        };
        let mut sym = Symbol {
            sec_code: sec.sec_code.clone(),
            ..Default::default()
        };
        if let Some(pit) = sec.default_pit()
            && let Some(board) = cat.board(pit.board)
        {
            sym.board = board.code.clone();
        }
        sym
    }

    /// R_FAMILY: stored until the end-of-families record; no event.
    pub(super) fn decode_option_family(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_family(body).map_err(super::super::rec_err)?;
        let id = parsed.first as i32;
        let family = OptionFamily {
            sec_id: parsed.sec_id,
            family_id: id,
            mat_date: family_date(id),
            lot_size: parsed.second,
        };
        self.events
            .option_families
            .entry(parsed.sec_id)
            .or_default()
            .insert(id, family);
        Ok(Vec::new())
    }

    /// R_END_OF_FAMILIES: one `OptionFamilies` with the families of the underlying by date.
    pub(super) fn decode_end_of_families(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_end_of_families(body).map_err(super::super::rec_err)?;
        let mut families: Vec<OptionFamily> = self
            .events
            .option_families
            .get(&parsed.sec_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        families.sort_by_key(|f| f.family_id);
        Ok(vec![Event::OptionFamilies(OptionFamilies {
            sec_id: parsed.sec_id,
            underlying: self.symbol_by_sec_id(parsed.sec_id),
            families,
            text: parsed.text,
        })])
    }

    /// R_END_OF_FAMILY.
    pub(super) fn decode_end_of_family(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_end_of_family(body).map_err(super::super::rec_err)?;
        Ok(vec![Event::EndOfFamily(EndOfFamily {
            sec_id: parsed.sec_id,
            opt_code: parsed.opt_code,
            code: parsed.code,
            text: parsed.text,
        })])
    }

    /// R_STRIKES: collected per (underlying, family) until the final byte, then reported once,
    /// sorted by price with calls before puts.
    pub(super) fn decode_option_strikes(&mut self, body: &[u8]) -> Result<Vec<Event>> {
        let parsed = records::parse_strikes(body).map_err(super::super::rec_err)?;
        let key = (parsed.sec_id, parsed.family_id);
        if !self.events.option_strikes.contains_key(&key) {
            let acc = OptionStrikes {
                sec_id: parsed.sec_id,
                underlying: self.symbol_by_sec_id(parsed.sec_id),
                family_id: parsed.family_id,
                mat_date: family_date(parsed.family_id as i32),
                ..Default::default()
            };
            self.events.option_strikes.insert(key, acc);
        }
        let acc = self
            .events
            .option_strikes
            .get_mut(&key)
            .expect("inserted above");
        for item in &parsed.items {
            acc.items.push(Strike {
                opt_code: item.opt_code.clone(),
                cp: item.cp,
                price: item.price,
            });
        }
        acc.r#final = parsed.r#final;
        if parsed.r#final == 0 {
            return Ok(Vec::new()); // more R_STRIKES follow (I: never seen live)
        }
        let mut acc = self
            .events
            .option_strikes
            .remove(&key)
            .expect("present above");
        // Stable, like Go's sort.SliceStable: 'C' sorts before 'P'.
        acc.items
            .sort_by(|a, b| a.price.cmp(&b.price).then(a.cp.cmp(&b.cp)));
        Ok(vec![Event::OptionStrikes(acc)])
    }
}
