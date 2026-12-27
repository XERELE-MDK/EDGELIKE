//! Langue de l'interface : français si le système l'est, anglais sinon.
//! `LEAFSTACK_LANG=en` ou `fr` force un choix.
use std::sync::OnceLock;

pub fn french() -> bool {
    static FRENCH: OnceLock<bool> = OnceLock::new();
    *FRENCH.get_or_init(|| {
        let names = ["LEAFSTACK_LANG", "LC_ALL", "LC_MESSAGES", "LANG"];
        is_french(names.iter().filter_map(|n| std::env::var(n).ok()))
    })
}

/// La première variable remplie décide, comme pour les autres programmes.
fn is_french(mut values: impl Iterator<Item = String>) -> bool {
    values.find(|v| !v.is_empty()).is_some_and(|v| v == "fr" || v.starts_with("fr_"))
}

/// Un texte dans les deux langues, écrites côte à côte pour n'en oublier aucune.
pub fn tr(en: &'static str, fr: &'static str) -> &'static str {
    if french() { fr } else { en }
}

/// Comme `format!`, avec le modèle anglais puis le modèle français.
macro_rules! trf {
    ($en:literal, $fr:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::french() { format!($fr $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}
pub(crate) use trf;

#[cfg(test)]
mod tests {
    use super::is_french;

    #[test]
    fn first_filled_variable_decides() {
        let check = |v: &[&str]| is_french(v.iter().map(|s| s.to_string()));
        assert!(check(&["fr_FR.UTF-8"]) && check(&["", "fr"]) && check(&["fr_CA.UTF-8", "en_US"]));
        assert!(!check(&["en", "fr_FR.UTF-8"]) && !check(&["C"]) && !check(&[]) && !check(&["fry"]));
    }
}
