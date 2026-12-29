//! Month labels for wiki actions and their audit periods, both in UTC.

use sp42_types::Timestamp;

pub(crate) fn month_key(epoch_ms: i64) -> String {
    let date = Timestamp::from_epoch_ms(epoch_ms).civil_date();
    let (year_month, _) = date.rsplit_once('-').expect("civil date includes day");
    year_month.to_owned()
}

pub(crate) fn french_month(epoch_ms: i64) -> String {
    let key = month_key(epoch_ms);
    let (year, month) = key.rsplit_once('-').expect("civil date includes month");
    let name = match month {
        "01" => "janvier",
        "02" => "février",
        "03" => "mars",
        "04" => "avril",
        "05" => "mai",
        "06" => "juin",
        "07" => "juillet",
        "08" => "août",
        "09" => "septembre",
        "10" => "octobre",
        "11" => "novembre",
        "12" => "décembre",
        _ => unreachable!("civil date has a valid month"),
    };
    format!("{name} {year}")
}
