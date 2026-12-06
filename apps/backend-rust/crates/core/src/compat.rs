//! A small `chrono`-shaped facade over [`jiff`].
//!
//! The backend used `chrono` for its civil dates, civil times and UTC
//! timestamps. `chrono` (and `chrono-tz`) are now unmaintained, so the types in
//! this module keep the call sites readable while the actual calendar and
//! timezone engine is `jiff`, which is actively maintained.
//!
//! Only the surface the backend actually uses is exposed. The behaviour that
//! matters is: dates are Gregorian civil dates, times are wall-clock times with
//! no zone, and [`DateTime`] is an instant in UTC. The PostgreSQL
//! `Encode`/`Decode` implementations delegate to `jiff-sqlx`, so the wire format
//! (DATE / TIME / TIMESTAMP / TIMESTAMPTZ) is unchanged.

use std::fmt;
use std::ops::{Add, AddAssign, Sub, SubAssign};
use std::str::FromStr;

use jiff::civil::{
    Date as JiffDate, DateTime as JiffDateTime, Time as JiffTime, Weekday as JiffWeekday,
};
use jiff::tz::TimeZone as JiffTimeZone;
use jiff::{SignedDuration, Span, Timestamp};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sqlx::decode::Decode;
use sqlx::encode::{Encode, IsNull};
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef, Postgres};
use sqlx::types::Type;

/// The error returned by the parsing helpers. It deliberately hides the
/// underlying `jiff` error so call sites keep the old `Result<_, _>` shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseError;

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid date or time")
    }
}

impl std::error::Error for ParseError {}

/// A civil Gregorian date (no time zone), the old `NaiveDate`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct NaiveDate(JiffDate);

/// A civil wall-clock time (no date, no zone), the old `NaiveTime`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct NaiveTime(JiffTime);

/// A civil date and wall-clock time (no zone), the old `NaiveDateTime`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct NaiveDateTime(JiffDateTime);

/// An instant in time, always UTC. This replaces `chrono::DateTime<Utc>`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime(Timestamp);

// Keep the wire format identical to `chrono::DateTime<Utc>`: RFC 3339 with a
// numeric `+00:00` offset rather than `Z`. The frontend and stored JSON already
// depend on the old shape.
impl Serialize for DateTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_rfc3339())
    }
}

impl<'de> Deserialize<'de> for DateTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value
            .parse::<Timestamp>()
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// A signed span of elapsed time, the old `chrono::Duration`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Duration(SignedDuration);

/// A number of calendar months, the old `crate::compat::Months`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Months(i64);

/// A day of the week, matching the old `crate::compat::Weekday` variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

/// Marker matching the old `crate::compat::Datelike` import.
pub trait Datelike {}
/// Marker matching the old `crate::compat::Timelike` import.
pub trait Timelike {}
/// Marker matching the old `crate::compat::TimeZone` import.
pub trait TimeZone {}

/// The UTC zone. Kept as a value so `Utc::now()` and
/// `Utc.from_utc_datetime(..)` keep compiling.
#[derive(Debug, Clone, Copy, Default)]
pub struct Utc;

impl Utc {
    pub fn now() -> DateTime {
        DateTime(Timestamp::now())
    }

    pub fn with_ymd_and_hms(
        &self,
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Result<DateTime, ParseError> {
        let date = NaiveDate::from_ymd_opt(year, month, day).ok_or(ParseError)?;
        let datetime = date.and_hms_opt(hour, minute, second).ok_or(ParseError)?;
        Ok(self.from_utc_datetime(&datetime))
    }

    pub fn from_utc_datetime(&self, dt: &NaiveDateTime) -> DateTime {
        DateTime(
            dt.0.to_zoned_datetime(JiffTimeZone::UTC)
                .expect("a civil datetime is always valid in UTC")
                .timestamp(),
        )
    }
}

impl Datelike for NaiveDate {}
impl Datelike for NaiveDateTime {}
impl Timelike for NaiveTime {}
impl Timelike for NaiveDateTime {}

impl NaiveDate {
    /// The underlying `jiff` civil date (used by the recurrence engine).
    pub fn as_jiff(&self) -> JiffDate {
        self.0
    }

    /// Wrap a `jiff` civil date.
    pub fn from_jiff(date: JiffDate) -> Self {
        Self(date)
    }

    pub fn from_ymd_opt(year: i32, month: u32, day: u32) -> Option<Self> {
        let year = i16::try_from(year).ok()?;
        let month = i8::try_from(month).ok()?;
        let day = i8::try_from(day).ok()?;
        JiffDate::new(year, month, day).ok().map(Self)
    }

    pub fn parse_from_str(value: &str, format: &str) -> Result<Self, ParseError> {
        JiffDate::strptime(format, value)
            .map(Self)
            .map_err(|_| ParseError)
    }

    pub fn format(&self, format: &str) -> String {
        self.0.strftime(format).to_string()
    }

    pub fn and_hms_opt(&self, hour: u32, minute: u32, second: u32) -> Option<NaiveDateTime> {
        let time = JiffTime::new(
            i8::try_from(hour).ok()?,
            i8::try_from(minute).ok()?,
            i8::try_from(second).ok()?,
            0,
        )
        .ok()?;
        Some(NaiveDateTime(self.0.to_datetime(time)))
    }

    pub fn and_time(&self, time: NaiveTime) -> NaiveDateTime {
        NaiveDateTime(self.0.to_datetime(time.0))
    }

    pub fn year(&self) -> i32 {
        i32::from(self.0.year())
    }

    pub fn month(&self) -> u32 {
        u32::try_from(self.0.month()).unwrap_or(1)
    }

    pub fn day(&self) -> u32 {
        u32::try_from(self.0.day()).unwrap_or(1)
    }

    pub fn weekday(&self) -> Weekday {
        Weekday::from_jiff(self.0.weekday())
    }

    pub fn checked_add_months(&self, months: Months) -> Option<Self> {
        self.0
            .checked_add(Span::new().months(months.0))
            .ok()
            .map(Self)
    }

    pub fn with_year(&self, year: i32) -> Option<Self> {
        let year = i16::try_from(year).ok()?;
        self.0.with().year(year).build().ok().map(Self)
    }

    pub fn checked_add_signed(&self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration.as_span()).ok().map(Self)
    }

    pub fn succ_opt(&self) -> Option<Self> {
        self.0.tomorrow().ok().map(Self)
    }

    pub fn pred_opt(&self) -> Option<Self> {
        self.0.yesterday().ok().map(Self)
    }
}

impl NaiveTime {
    pub fn from_hms_opt(hour: u32, minute: u32, second: u32) -> Option<Self> {
        JiffTime::new(
            i8::try_from(hour).ok()?,
            i8::try_from(minute).ok()?,
            i8::try_from(second).ok()?,
            0,
        )
        .ok()
        .map(Self)
    }

    pub fn parse_from_str(value: &str, format: &str) -> Result<Self, ParseError> {
        JiffTime::strptime(format, value)
            .map(Self)
            .map_err(|_| ParseError)
    }

    pub fn format(&self, format: &str) -> String {
        self.0.strftime(format).to_string()
    }

    pub fn hour(&self) -> u32 {
        u32::try_from(self.0.hour()).unwrap_or(0)
    }

    pub fn minute(&self) -> u32 {
        u32::try_from(self.0.minute()).unwrap_or(0)
    }

    pub fn second(&self) -> u32 {
        u32::try_from(self.0.second()).unwrap_or(0)
    }
}

impl NaiveDateTime {
    pub fn parse_from_str(value: &str, format: &str) -> Result<Self, ParseError> {
        JiffDateTime::strptime(format, value)
            .map(Self)
            .map_err(|_| ParseError)
    }

    pub fn format(&self, format: &str) -> String {
        self.0.strftime(format).to_string()
    }

    pub fn date(&self) -> NaiveDate {
        NaiveDate(self.0.date())
    }

    pub fn time(&self) -> NaiveTime {
        NaiveTime(self.0.time())
    }

    pub fn hour(&self) -> u32 {
        u32::try_from(self.0.hour()).unwrap_or(0)
    }

    pub fn minute(&self) -> u32 {
        u32::try_from(self.0.minute()).unwrap_or(0)
    }

    pub fn second(&self) -> u32 {
        u32::try_from(self.0.second()).unwrap_or(0)
    }

    pub fn and_utc(&self) -> DateTime {
        Utc.from_utc_datetime(self)
    }
}

impl DateTime {
    pub fn now() -> Self {
        Self(Timestamp::now())
    }

    pub fn parse_from_rfc3339(value: &str) -> Result<Self, ParseError> {
        value.parse::<Timestamp>().map(Self).map_err(|_| ParseError)
    }

    pub fn parse_from_str(value: &str, format: &str) -> Result<Self, ParseError> {
        Timestamp::strptime(format, value)
            .map(Self)
            .map_err(|_| ParseError)
    }

    /// The UTC instant rendered as a civil date in the named IANA zone.
    pub fn date_in_time_zone(&self, time_zone: &str) -> Option<NaiveDate> {
        let zone = JiffTimeZone::get(time_zone).ok()?;
        Some(NaiveDate(self.0.to_zoned_datetime(zone).date()))
    }

    /// The UTC instant rendered as a civil datetime in the named IANA zone.
    pub fn civil_in_time_zone(&self, time_zone: &str) -> Option<NaiveDateTime> {
        let zone = JiffTimeZone::get(time_zone).ok()?;
        Some(NaiveDateTime(self.0.to_zoned_datetime(zone).datetime()))
    }

    pub fn from_timestamp(seconds: i64, nanos: u32) -> Option<Self> {
        Timestamp::new(seconds, i32::try_from(nanos).ok()?)
            .ok()
            .map(Self)
    }

    pub fn from_timestamp_millis(millis: i64) -> Option<Self> {
        Timestamp::from_millisecond(millis).ok().map(Self)
    }

    pub fn timestamp(&self) -> i64 {
        self.0.as_second()
    }

    pub fn date_naive(&self) -> NaiveDate {
        NaiveDate(self.0.to_zoned_datetime(JiffTimeZone::UTC).date())
    }

    pub fn signed_duration_since(&self, other: DateTime) -> Duration {
        Duration(self.0.duration_since(other.0))
    }

    pub fn with_timezone(&self, _zone: &Utc) -> DateTime {
        *self
    }

    pub fn hour(&self) -> u32 {
        u32::try_from(self.0.to_zoned_datetime(JiffTimeZone::UTC).hour()).unwrap_or(0)
    }

    pub fn minute(&self) -> u32 {
        u32::try_from(self.0.to_zoned_datetime(JiffTimeZone::UTC).minute()).unwrap_or(0)
    }

    pub fn second(&self) -> u32 {
        u32::try_from(self.0.to_zoned_datetime(JiffTimeZone::UTC).second()).unwrap_or(0)
    }

    pub fn timestamp_subsec_micros(&self) -> u32 {
        u32::try_from(self.0.subsec_microsecond()).unwrap_or(0)
    }

    pub fn format(&self, format: &str) -> String {
        self.0.strftime(format).to_string()
    }

    pub fn to_rfc3339(&self) -> String {
        // Match `chrono::DateTime<Utc>::to_rfc3339()`: a numeric `+00:00`
        // offset, not `Z`, and fractional seconds only when non-zero.
        self.0
            .to_zoned_datetime(JiffTimeZone::UTC)
            .strftime("%Y-%m-%dT%H:%M:%S%.f+00:00")
            .to_string()
    }
}

impl Duration {
    pub fn days(days: i64) -> Self {
        Self(SignedDuration::from_hours(days.saturating_mul(24)))
    }

    pub fn weeks(weeks: i64) -> Self {
        Self(SignedDuration::from_hours(weeks.saturating_mul(24 * 7)))
    }

    pub fn hours(hours: i64) -> Self {
        Self(SignedDuration::from_hours(hours))
    }

    pub fn minutes(minutes: i64) -> Self {
        Self(SignedDuration::from_mins(minutes))
    }

    pub fn seconds(seconds: i64) -> Self {
        Self(SignedDuration::from_secs(seconds))
    }

    pub fn milliseconds(millis: i64) -> Self {
        Self(SignedDuration::from_millis(millis))
    }

    pub fn num_days(&self) -> i64 {
        self.0.as_secs() / 86_400
    }

    pub fn num_hours(&self) -> i64 {
        self.0.as_secs() / 3_600
    }

    pub fn num_minutes(&self) -> i64 {
        self.0.as_secs() / 60
    }

    pub fn num_seconds(&self) -> i64 {
        self.0.as_secs()
    }

    pub fn num_milliseconds(&self) -> i64 {
        i64::try_from(self.0.as_millis()).unwrap_or(i64::MAX)
    }

    pub fn is_zero(&self) -> bool {
        self.0.is_zero()
    }

    fn as_span(&self) -> Span {
        // Civil date arithmetic only moves in whole days.
        Span::new().days(self.0.as_secs() / 86_400)
    }
}

impl Months {
    pub fn new(months: u32) -> Self {
        Self(i64::from(months))
    }
}

impl Weekday {
    fn from_jiff(day: JiffWeekday) -> Self {
        match day {
            JiffWeekday::Monday => Self::Mon,
            JiffWeekday::Tuesday => Self::Tue,
            JiffWeekday::Wednesday => Self::Wed,
            JiffWeekday::Thursday => Self::Thu,
            JiffWeekday::Friday => Self::Fri,
            JiffWeekday::Saturday => Self::Sat,
            JiffWeekday::Sunday => Self::Sun,
        }
    }

    pub fn num_days_from_monday(self) -> u32 {
        match self {
            Self::Mon => 0,
            Self::Tue => 1,
            Self::Wed => 2,
            Self::Thu => 3,
            Self::Fri => 4,
            Self::Sat => 5,
            Self::Sun => 6,
        }
    }
}

impl fmt::Display for NaiveDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for NaiveTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for NaiveDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Add<Duration> for NaiveDate {
    type Output = NaiveDate;

    fn add(self, rhs: Duration) -> Self::Output {
        NaiveDate(
            self.0
                .checked_add(rhs.as_span())
                .expect("date addition overflowed"),
        )
    }
}

impl Sub<Duration> for NaiveDate {
    type Output = NaiveDate;

    fn sub(self, rhs: Duration) -> Self::Output {
        NaiveDate(
            self.0
                .checked_sub(rhs.as_span())
                .expect("date subtraction overflowed"),
        )
    }
}

impl Sub<NaiveDate> for NaiveDate {
    type Output = Duration;

    fn sub(self, rhs: NaiveDate) -> Self::Output {
        // `Sub` is `self - rhs`, so measure from `rhs` to `self`.
        Duration(self.0.duration_since(rhs.0))
    }
}

impl AddAssign<Duration> for NaiveDate {
    fn add_assign(&mut self, rhs: Duration) {
        *self = *self + rhs;
    }
}

impl SubAssign<Duration> for NaiveDate {
    fn sub_assign(&mut self, rhs: Duration) {
        *self = *self - rhs;
    }
}

impl Add<Duration> for DateTime {
    type Output = DateTime;

    fn add(self, rhs: Duration) -> Self::Output {
        DateTime(
            self.0
                .checked_add(rhs.0)
                .expect("timestamp addition overflowed"),
        )
    }
}

impl Sub<Duration> for DateTime {
    type Output = DateTime;

    fn sub(self, rhs: Duration) -> Self::Output {
        DateTime(
            self.0
                .checked_sub(rhs.0)
                .expect("timestamp subtraction overflowed"),
        )
    }
}

impl Sub<DateTime> for DateTime {
    type Output = Duration;

    fn sub(self, rhs: DateTime) -> Self::Output {
        Duration(self.0.duration_since(rhs.0))
    }
}

impl AddAssign<Duration> for DateTime {
    fn add_assign(&mut self, rhs: Duration) {
        *self = *self + rhs;
    }
}

impl SubAssign<Duration> for DateTime {
    fn sub_assign(&mut self, rhs: Duration) {
        *self = *self - rhs;
    }
}

impl Add<Duration> for NaiveDateTime {
    type Output = NaiveDateTime;

    fn add(self, rhs: Duration) -> Self::Output {
        NaiveDateTime(
            self.0
                .checked_add(rhs.0)
                .expect("datetime addition overflowed"),
        )
    }
}

impl Sub<Duration> for NaiveDateTime {
    type Output = NaiveDateTime;

    fn sub(self, rhs: Duration) -> Self::Output {
        NaiveDateTime(
            self.0
                .checked_sub(rhs.0)
                .expect("datetime subtraction overflowed"),
        )
    }
}

impl Sub<NaiveDateTime> for NaiveDateTime {
    type Output = Duration;

    fn sub(self, rhs: NaiveDateTime) -> Self::Output {
        Duration(self.0.duration_since(rhs.0))
    }
}

impl FromStr for NaiveDate {
    type Err = ParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse::<JiffDate>().map(Self).map_err(|_| ParseError)
    }
}

impl FromStr for DateTime {
    type Err = ParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse::<Timestamp>().map(Self).map_err(|_| ParseError)
    }
}

// Each facade type delegates to the matching `jiff-sqlx` wrapper so the
// PostgreSQL type (DATE / TIME / TIMESTAMP / TIMESTAMPTZ) is unchanged.
impl Type<Postgres> for NaiveDate {
    fn type_info() -> PgTypeInfo {
        <jiff_sqlx::Date as Type<Postgres>>::type_info()
    }
}

impl Encode<'_, Postgres> for NaiveDate {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        jiff_sqlx::Date::from(self.0).encode_by_ref(buf)
    }
}

impl<'r> Decode<'r, Postgres> for NaiveDate {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let inner = <jiff_sqlx::Date as Decode<'r, Postgres>>::decode(value)?;
        Ok(NaiveDate(inner.to_jiff()))
    }
}

impl Type<Postgres> for NaiveTime {
    fn type_info() -> PgTypeInfo {
        <jiff_sqlx::Time as Type<Postgres>>::type_info()
    }
}

impl Encode<'_, Postgres> for NaiveTime {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        jiff_sqlx::Time::from(self.0).encode_by_ref(buf)
    }
}

impl<'r> Decode<'r, Postgres> for NaiveTime {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let inner = <jiff_sqlx::Time as Decode<'r, Postgres>>::decode(value)?;
        Ok(NaiveTime(inner.to_jiff()))
    }
}

impl Type<Postgres> for NaiveDateTime {
    fn type_info() -> PgTypeInfo {
        <jiff_sqlx::DateTime as Type<Postgres>>::type_info()
    }
}

impl Encode<'_, Postgres> for NaiveDateTime {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        jiff_sqlx::DateTime::from(self.0).encode_by_ref(buf)
    }
}

impl<'r> Decode<'r, Postgres> for NaiveDateTime {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let inner = <jiff_sqlx::DateTime as Decode<'r, Postgres>>::decode(value)?;
        Ok(NaiveDateTime(inner.to_jiff()))
    }
}

impl Type<Postgres> for DateTime {
    fn type_info() -> PgTypeInfo {
        <jiff_sqlx::Timestamp as Type<Postgres>>::type_info()
    }
}

impl Encode<'_, Postgres> for DateTime {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        jiff_sqlx::Timestamp::from(self.0).encode_by_ref(buf)
    }
}

impl<'r> Decode<'r, Postgres> for DateTime {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let inner = <jiff_sqlx::Timestamp as Decode<'r, Postgres>>::decode(value)?;
        Ok(DateTime(inner.to_jiff()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_matches_the_old_chrono_shape() {
        let instant = DateTime::from_timestamp(0, 0).unwrap();
        assert_eq!(
            serde_json::to_string(&instant).unwrap(),
            "\"1970-01-01T00:00:00+00:00\""
        );
        let date = NaiveDate::from_ymd_opt(2026, 10, 18).unwrap();
        assert_eq!(serde_json::to_string(&date).unwrap(), "\"2026-10-18\"");
        let time = NaiveTime::from_hms_opt(9, 5, 0).unwrap();
        assert_eq!(serde_json::to_string(&time).unwrap(), "\"09:05:00\"");
        let civil = date.and_hms_opt(9, 0, 0).unwrap();
        assert_eq!(
            serde_json::to_string(&civil).unwrap(),
            "\"2026-10-18T09:00:00\""
        );
    }

    #[test]
    fn date_arithmetic_keeps_chrono_direction() {
        let march = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let february = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
        assert_eq!((march - february).num_days(), 28);
        assert_eq!((february - march).num_days(), -28);
        assert_eq!(
            (february + Duration::days(28)).to_string(),
            "2026-03-01"
        );
        assert_eq!(
            (march - Duration::days(28)).to_string(),
            "2026-02-01"
        );
    }

    #[test]
    fn parses_the_old_and_new_offsets() {
        let zulu: DateTime = serde_json::from_str("\"2026-10-18T09:00:00Z\"").unwrap();
        let numerical: DateTime = serde_json::from_str("\"2026-10-18T09:00:00+00:00\"").unwrap();
        assert_eq!(zulu, numerical);
    }

    #[test]
    fn month_addition_clamps_and_fractional_rfc3339() {
        let jan31 = NaiveDate::from_ymd_opt(2026, 1, 31).unwrap();
        assert_eq!(
            jan31
                .checked_add_months(Months::new(1))
                .expect("jiff clamps to the last valid day")
                .to_string(),
            "2026-02-28"
        );
        let instant = DateTime::from_timestamp(0, 123_456_000).unwrap();
        assert_eq!(
            instant.to_rfc3339(),
            "1970-01-01T00:00:00.123456+00:00"
        );
    }

    #[test]
    fn time_zone_conversion_and_dst() {
        // 2026-01-01T12:00:00Z in London is 12:00 (GMT).
        let winter = DateTime::from_timestamp(1_767_268_800, 0).unwrap();
        assert_eq!(
            winter
                .civil_in_time_zone("Europe/London")
                .unwrap()
                .format("%Y-%m-%d %H:%M"),
            "2026-01-01 12:00"
        );
        // 2026-07-01T12:00:00Z in London is 13:00 (BST).
        let summer = DateTime::from_timestamp(1_782_907_200, 0).unwrap();
        assert_eq!(
            summer
                .civil_in_time_zone("Europe/London")
                .unwrap()
                .format("%H:%M"),
            "13:00"
        );
        // The email poller defaults to the literal "UTC" name.
        assert_eq!(
            winter.civil_in_time_zone("UTC").unwrap().format("%H:%M"),
            "12:00"
        );
        // 2026-01-01T00:30:00Z is still 2025-12-31 in New York.
        let boundary = DateTime::from_timestamp(1_767_227_400, 0).unwrap();
        assert_eq!(
            boundary
                .date_in_time_zone("America/New_York")
                .unwrap()
                .to_string(),
            "2025-12-31"
        );
        assert!(winter.date_in_time_zone("Not/AZone").is_none());
    }
}
