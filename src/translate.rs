//! Транслитерация/перекодировка RU ↔ EN.
//! Взаимно однозначная замена символов,
//! дополнительный реверс для случая EN→RU.

/// Обратимое соответствие символов RU ↔ EN:
/// символ на позиции i в EN заменяется на символ на позиции i в RU.
const PAIRS: [(char, char); 69] = [
    // строчные
    ('a', 'ф'), ('b', 'и'), ('c', 'с'), ('d', 'в'), ('e', 'у'),
    ('f', 'а'), ('g', 'п'), ('h', 'р'), ('i', 'ш'), ('j', 'о'),
    ('k', 'л'), ('l', 'д'), ('m', 'ь'), ('n', 'т'), ('o', 'щ'),
    ('p', 'з'), ('q', 'й'), ('r', 'к'), ('s', 'ы'), ('t', 'е'),
    ('u', 'г'), ('v', 'м'), ('w', 'ц'), ('x', 'ч'), ('y', 'н'),
    ('z', 'я'),
    // заглавные
    ('A', 'Ф'), ('B', 'И'), ('C', 'С'), ('D', 'В'), ('E', 'У'),
    ('F', 'А'), ('G', 'П'), ('H', 'Р'), ('I', 'Ш'), ('J', 'О'),
    ('K', 'Л'), ('L', 'Д'), ('M', 'Ь'), ('N', 'Т'), ('O', 'Щ'),
    ('P', 'З'), ('Q', 'Й'), ('R', 'К'), ('S', 'Ы'), ('T', 'Е'),
    ('U', 'Г'), ('V', 'М'), ('W', 'Ц'), ('X', 'Ч'), ('Y', 'Н'),
    ('Z', 'Я'),
    // спец-символы, отличающиеся между раскладками
    ('[', 'х'), (']', 'ъ'), (';', 'ж'), ('\'', 'э'), ('`', 'ё'),
    (',', 'б'), ('.', 'ю'),
    ('#', '№'), ('@', '"'), ('$', ';'), ('^', ':'), ('&', '?'),
    ('{', 'Х'), ('}', 'Ъ'), (':', 'Ж'), ('"', 'Э'), ('~', 'Ё'),
];

fn build_maps() -> (Vec<(char, char)>, Vec<(char, char)>) {
    let mut en2ru: Vec<(char, char)> = Vec::new();
    let mut ru2en: Vec<(char, char)> = Vec::new();
    for &(en, ru) in PAIRS.iter() {
        // Первое вхождение выигрывает (дубликаты вроде { → Х и { → Б)
        if !en2ru.iter().any(|(e, _)| *e == en) {
            en2ru.push((en, ru));
        }
        if !ru2en.iter().any(|(_, r)| *r == ru) {
            ru2en.push((ru, en));
        }
    }
    (en2ru, ru2en)
}

/// Возвращает true, если в тексте есть латиница (значит переводим EN → RU).
pub fn has_latin(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_alphabetic())
}

/// Возвращает true, если в тексте есть кириллица (значит переводим RU → EN).
pub fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

/// Перевод текста из EN в RU (символ за символом).
pub fn en_to_ru(text: &str) -> String {
    let (en2ru, _) = build_maps();
    text.chars()
        .map(|c| match en2ru.iter().find(|(e, _)| *e == c) {
            Some(&(_, r)) => r,
            None => c,
        })
        .collect()
}

/// Перевод текста из RU в EN (символ за символом).
pub fn ru_to_en(text: &str) -> String {
    let (_, ru2en) = build_maps();
    // ru2en хранит пары (ru, en): ищем по первому элементу
    text.chars()
        .map(|c| match ru2en.iter().find(|(r, _)| *r == c) {
            Some(&(_, e)) => e,
            None => c,
        })
        .collect()
}

/// Умная конвертация: определяет направление по содержимому
/// (наличие латиницы → EN→RU, иначе RU→EN)
/// и возвращает (результат, направление).
pub fn convert(text: &str) -> (String, Direction) {
    if has_latin(text) {
        (en_to_ru(text), Direction::EnToRu)
    } else if has_cyrillic(text) {
        (ru_to_en(text), Direction::RuToEn)
    } else {
        // Нет букв — считаем RU→EN, спец-символы тоже переключим
        (ru_to_en(text), Direction::RuToEn)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    EnToRu,
    RuToEn,
}

impl Direction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Direction::EnToRu => "EN → RU",
            Direction::RuToEn => "RU → EN",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_ghbdtn() {
        // "ghbdtn" = "привет" в йцукен-раскладке
        assert_eq!(en_to_ru("ghbdtn"), "привет");
        assert_eq!(ru_to_en("привет"), "ghbdtn");
    }

    #[test]
    fn punctuation() {
        // "ckexfq" = "случай" в йцукен-раскладке
        assert_eq!(en_to_ru("ckexfq"), "случай");
        assert_eq!(en_to_ru("`"), "ё");
    }

    #[test]
    fn direction_detect() {
        assert!(has_latin("hello"));
        assert!(has_cyrillic("привет"));
        assert!(!has_latin("привет"));
    }
}
