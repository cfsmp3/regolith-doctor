//! Layout and variant names from an XKB rules XML registry.

use std::collections::{BTreeMap, BTreeSet};

use crate::markup::{self, Element, MarkupError};

/// Names exported by one registry file, with variants under their layouts.
#[derive(Default)]
pub struct Registry(BTreeMap<String, BTreeSet<String>>);

impl Registry {
    /// Reads layout names and variant names in their respective lists.
    pub fn parse(text: &str) -> Result<Self, MarkupError> {
        let root = markup::parse(text)?;
        let mut result = Self::default();
        if root.name == "xkbConfigRegistry" {
            for list in root.elements().filter(|item| item.name == "layoutList") {
                for layout in list.elements().filter(|item| item.name == "layout") {
                    let Some(name) = name(layout) else { continue };
                    let variants = layout
                        .elements()
                        .filter(|item| item.name == "variantList")
                        .flat_map(Element::elements)
                        .filter(|item| item.name == "variant")
                        .filter_map(self::name);
                    result.0.entry(name).or_default().extend(variants);
                }
            }
        }
        Ok(result)
    }

    /// Whether this registry names a layout, and its variant if requested.
    pub fn contains(&self, layout: &str, variant: Option<&str>) -> bool {
        self.0
            .get(layout)
            .is_some_and(|variants| variant.is_none_or(|name| variants.contains(name)))
    }
}

fn name(entry: &Element) -> Option<String> {
    let found = entry
        .elements()
        .find(|child| child.name == "name")
        .or_else(|| {
            entry
                .elements()
                .find(|child| child.name == "configItem")?
                .elements()
                .find(|child| child.name == "name")
        })?;
    let text = found.text();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::Registry;

    #[test]
    fn a_variant_is_registered_only_under_its_own_layout() {
        let registry = Registry::parse(
            r#"
            <xkbConfigRegistry><layoutList>
              <layout><configItem><name>other</name></configItem><variantList>
                <variant><configItem><name>special</name></configItem></variant>
              </variantList></layout>
              <layout><name>mine</name><variantList>
                <variant><name>ordinary</name></variant>
                <variant><name> </name></variant>
              </variantList></layout>
              <layout><configItem/></layout>
            </layoutList></xkbConfigRegistry>
        "#,
        )
        .unwrap();
        assert!(registry.contains("mine", None));
        assert!(registry.contains("mine", Some("ordinary")));
        assert!(registry.contains("other", Some("special")));
        assert!(!registry.contains("mine", Some("special")));
        assert!(!registry.contains("mine", Some("")));

        let unrelated = Registry::parse("<layout><name>mine</name></layout>").unwrap();
        assert!(!unrelated.contains("mine", None));
    }
}
