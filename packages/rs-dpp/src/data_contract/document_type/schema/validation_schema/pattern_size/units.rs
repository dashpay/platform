//! What the size of a pattern costs the code of a contract, in computation units (protocol version
//! 17).

use super::PatternSize;
use platform_version::version::fee::smart_contract::FeeSmartContractSchemaUnits;

impl PatternSize {
    /// The units one byte of a text costs. A class that names a property of Unicode counts as
    /// another one: read from the end of a text, it can have to follow very many ways.
    fn units_for_a_byte(&self, units: &FeeSmartContractSchemaUnits) -> u64 {
        sum_of_products([
            (1, units.text_byte),
            (self.steps, units.step_byte),
            (
                self.classes.saturating_add(self.properties),
                units.class_byte,
            ),
        ])
    }

    /// The units matching a text costs.
    pub(crate) fn units_to_match(&self, text: &str, units: &FeeSmartContractSchemaUnits) -> u64 {
        (text.len() as u64)
            .saturating_add(1)
            .saturating_mul(self.units_for_a_byte(units))
    }

    /// The units compiling the pattern costs.
    pub(crate) fn units_to_compile(&self, units: &FeeSmartContractSchemaUnits) -> u64 {
        sum_of_products([
            (1, units.pattern),
            (self.units_for_a_byte(units), units.compiled_as_bytes),
            (self.properties, units.pattern_property),
            (self.folded, units.folded_character),
        ])
    }
}

fn sum_of_products<const N: usize>(products: [(u64, u32); N]) -> u64 {
    products.into_iter().fold(0, |sum, (count, price)| {
        sum.saturating_add(count.saturating_mul(price.into()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_count_no_less_than_the_most_for_a_pattern_too_large_to_count() {
        let size = PatternSize::of_index_pattern("(?:(?:a{4000000000}){4000000000}){4000000000}");
        let units = FeeSmartContractSchemaUnits {
            step_byte: 1,
            compiled_as_bytes: 1,
            ..Default::default()
        };
        let size = size.expect("the pattern should parse");
        assert_eq!(size.units_to_match("", &units), u64::MAX);
        assert_eq!(size.units_to_compile(&units), u64::MAX);
    }
}
