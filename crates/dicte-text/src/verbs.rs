//! Is a word a conjugated verb? Used to decide whether «می»/«نمی» in front of it is the verb
//! prefix (which takes a half-space) or part of an ordinary word (میدان، میزان، میوه).
//!
//! Ported from nepi (`persian-mi-prefix.js`). A regex cannot tell «میرود» from «میدان»: the
//! difference is lexical. But the question is closed: «می» is a prefix only when the rest of the
//! word is a verb stem plus a personal ending, and Persian verb stems are a fixed, short list.
//! Anything unknown is left alone: at worst a half-space is missing, which is cosmetic; a broken
//! word changes the meaning.

/// Present stems: always need an ending («میدان» is not a verb, «می‌داند» is).
const PRESENT_STEMS: &[&str] = &[
    "آ", "آور", "آموز", "آفرین", "آزما", "آرا", "آمیز", "افت", "افزا", "افروز", "انداز", "اندیش", "انگار",
    "ایست", "بار", "باز", "باش", "باف", "بالد", "بخش", "بر", "بند", "بین", "پاش", "پذیر", "پر", "پرداز",
    "پرس", "پرور", "پز", "پوش", "پیچ", "پیوند", "تاب", "تراش", "ترس", "ترسان", "توان", "تپ", "جنب", "جنگ",
    "جو", "چرخ", "چسب", "چش", "چین", "خار", "خواب", "خواه", "خوان", "خور", "خیز", "خند", "دار", "دان", "ده",
    "دزد", "دم", "دو", "دوز", "رس", "رسان", "رقص", "رنج", "رو", "ریز", "ران", "زا", "زن", "ساز", "ستان",
    "ستای", "سنج", "سوز", "شکاف", "شکن", "شمار", "شناس", "شنو", "شو", "طلب", "غلت", "فرست", "فروش", "فهم",
    "کار", "کاه", "کش", "کن", "کوب", "گذار", "گذر", "گرد", "گری", "گریز", "گز", "گنج", "گیر", "گو", "لرز",
    "مان", "مال", "میر", "نال", "نشین", "نگر", "نما", "نویس", "نوش", "وز", "ورز", "یاب",
];

/// Past stems: the third person singular has no ending («می‌رفت»).
const PAST_STEMS: &[&str] = &[
    "آمد", "آورد", "آموخت", "آفرید", "افتاد", "افزود", "انداخت", "اندیشید", "ایستاد", "باخت", "بافت",
    "بخشید", "برد", "بست", "بود", "پخت", "پذیرفت", "پرداخت", "پرسید", "پرورد", "پوشید", "پیچید", "پیوست",
    "تابید", "تراشید", "ترسید", "توانست", "تپید", "جست", "جنگید", "چرخید", "چسبید", "چید", "خواست", "خواند",
    "خوابید", "خورد", "خندید", "داد", "داشت", "دانست", "دزدید", "دمید", "دوخت", "دوید", "دید", "رسید", "رفت",
    "رقصید", "ریخت", "راند", "زد", "ساخت", "سنجید", "سوخت", "شد", "شکافت", "شکست", "شمرد", "شناخت", "شنید",
    "طلبید", "غلتید", "فرستاد", "فروخت", "فهمید", "کاشت", "کاست", "کرد", "کشید", "کوبید", "گذاشت", "گذشت",
    "گرفت", "گردید", "گریست", "گزید", "گفت", "گنجید", "لرزید", "ماند", "مالید", "مرد", "نالید", "نشست",
    "نگریست", "نمود", "نوشت", "نوشید", "ورزید", "وزید", "یافت", "فرمود", "خرید", "گشت", "گسست",
];

/// Personal endings, longest first.
const ENDINGS: &[&str] = &["یم", "ید", "ند", "م", "ی", "د", ""];

/// Whether `rest` (the word after «می») is a conjugated verb form.
pub fn is_verb_form(rest: &str) -> bool {
    for ending in ENDINGS {
        let Some(stem) = rest.strip_suffix(ending) else { continue };
        if stem.is_empty() {
            continue;
        }
        // A present stem without an ending is not a verb: «میدان»، «میگو»، «میکار».
        if !ending.is_empty() && PRESENT_STEMS.contains(&stem) {
            return true;
        }
        if PAST_STEMS.contains(&stem) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_stem_needs_an_ending() {
        assert!(!is_verb_form("دان"));
        assert!(!is_verb_form("گو"));
        assert!(is_verb_form("دانم"));
    }

    #[test]
    fn past_stem_alone_is_a_verb() {
        assert!(is_verb_form("رفت"));
        assert!(is_verb_form("کرد"));
    }

    #[test]
    fn unknown_stems_are_rejected() {
        assert!(!is_verb_form("سر"));
        assert!(!is_verb_form("راث"));
    }
}
