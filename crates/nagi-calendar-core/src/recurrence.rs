use crate::model::{EventDraft, Interval, OccurrenceKey, Schedule, ZoneContext};
use crate::store::check_limit;
use crate::time::{Date, LocalDateTime, TimeZoneResolver, DAY};
use crate::{Error, Result};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Frequency {
    Daily,
    Weekly { weekdays: BTreeSet<u8> },
    Monthly,
    InstantEvery { micros: i64 },
}
/// Exactly one bound, by construction. UNTIL is inclusive and uses the schedule domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecurrenceBound {
    Count(u32),
    Until(OccurrenceKey),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recurrence {
    pub frequency: Frequency,
    pub interval: u32,
    pub bound: RecurrenceBound,
}
#[derive(Clone, Copy, Debug)]
pub struct ExpansionLimits {
    pub max_scan: usize,
    pub max_output: usize,
}
impl ExpansionLimits {
    pub fn validate(self) -> Result<()> {
        check_limit(self.max_scan)?;
        check_limit(self.max_output)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub original_key: OccurrenceKey,
    pub schedule: Schedule,
    pub interval: Interval,
}

fn local_of(key: OccurrenceKey) -> Result<LocalDateTime> {
    match key {
        OccurrenceKey::Local(t) => Ok(t),
        OccurrenceKey::Date(d) => Ok(LocalDateTime::midnight(d)),
        _ => Err(Error::InvalidRecurrence),
    }
}
fn key_like(base: OccurrenceKey, t: LocalDateTime) -> OccurrenceKey {
    match base {
        OccurrenceKey::Date(_) => OccurrenceKey::Date(t.date()),
        _ => OccurrenceKey::Local(t),
    }
}
fn gcd(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left
}
fn is_leap_year_mod_400(year: u64) -> bool {
    year.checked_rem(4) == Some(0)
        && (year.checked_rem(100) != Some(0) || year.checked_rem(400) == Some(0))
}
impl Recurrence {
    pub fn validate(&self, base: OccurrenceKey) -> Result<()> {
        if self.interval == 0 || self.interval > 65_536 {
            return Err(Error::InvalidRecurrence);
        }
        match (&self.frequency, base) {
            (Frequency::InstantEvery { micros }, OccurrenceKey::Instant(_)) if *micros > 0 => {}
            (
                Frequency::Daily | Frequency::Monthly,
                OccurrenceKey::Local(_) | OccurrenceKey::Date(_),
            ) => {}
            (Frequency::Weekly { weekdays }, OccurrenceKey::Local(_) | OccurrenceKey::Date(_))
                if !weekdays.is_empty() && weekdays.iter().all(|d| *d < 7) => {}
            _ => return Err(Error::InvalidRecurrence),
        }
        match self.bound {
            RecurrenceBound::Count(n) if n == 0 || n > 65_536 => Err(Error::InvalidRecurrence),
            RecurrenceBound::Until(k)
                if std::mem::discriminant(&k) != std::mem::discriminant(&base) || k < base =>
            {
                Err(Error::InvalidRecurrence)
            }
            _ => Ok(()),
        }
    }
    /// Probe advances even when an invalid month/weekday emits no occurrence.
    fn candidate(
        &self,
        base: OccurrenceKey,
        index: u64,
    ) -> Result<(OccurrenceKey, Option<OccurrenceKey>)> {
        let step = index
            .checked_mul(u64::from(self.interval))
            .ok_or(Error::Overflow)?;
        match self.frequency {
            Frequency::InstantEvery { micros } => {
                let OccurrenceKey::Instant(start) = base else {
                    return Err(Error::InvalidRecurrence);
                };
                let delta = i64::try_from(step)
                    .map_err(|_| Error::Overflow)?
                    .checked_mul(micros)
                    .ok_or(Error::Overflow)?;
                let key = OccurrenceKey::Instant(start.checked_add(delta)?);
                Ok((key, Some(key)))
            }
            Frequency::Daily => {
                let t = local_of(base)?;
                let delta = i64::try_from(step)
                    .map_err(|_| Error::Overflow)?
                    .checked_mul(DAY)
                    .ok_or(Error::Overflow)?;
                let key = key_like(base, t.checked_add(delta)?);
                Ok((key, Some(key)))
            }
            Frequency::Weekly { ref weekdays } => {
                let t = local_of(base)?;
                let date = t
                    .date()
                    .add_days(i64::try_from(index).map_err(|_| Error::Overflow)?)?;
                let key = key_like(base, t.with_date(date));
                let weeks =
                    (date.epoch_days() - t.date().epoch_days() + i64::from(t.date().weekday())) / 7;
                let accepted =
                    weeks % i64::from(self.interval) == 0 && weekdays.contains(&date.weekday());
                Ok((key, accepted.then_some(key)))
            }
            Frequency::Monthly => {
                let t = local_of(base)?;
                let date = t.date();
                let absolute = u64::from(date.year() - 1) * 12 + u64::from(date.month() - 1) + step;
                if absolute >= 9999 * 12 {
                    return Err(Error::InvalidDate);
                }
                let year = (absolute / 12 + 1) as u16;
                let month = (absolute % 12 + 1) as u8;
                let probe = key_like(base, t.with_date(Date::new(year, month, 1)?));
                let candidate = Date::new(year, month, date.day())
                    .ok()
                    .map(|d| key_like(base, t.with_date(d)));
                Ok((candidate.unwrap_or(probe), candidate))
            }
        }
    }
    fn generated_before(&self, base: OccurrenceKey, index: usize) -> Result<u32> {
        let generated = match &self.frequency {
            Frequency::InstantEvery { .. } | Frequency::Daily => {
                return u32::try_from(index).map_err(|_| Error::Overflow)
            }
            Frequency::Weekly { weekdays } => {
                self.weekly_generated_before(base, weekdays, index)?
            }
            Frequency::Monthly => self.monthly_generated_before(base, index)?,
        };
        match self.bound {
            RecurrenceBound::Count(count) if generated >= u64::from(count) => Ok(count),
            _ => u32::try_from(generated).map_err(|_| Error::Overflow),
        }
    }

    fn weekly_generated_before(
        &self,
        base: OccurrenceKey,
        weekdays: &BTreeSet<u8>,
        index: usize,
    ) -> Result<u64> {
        let base_date = local_of(base)?.date();
        let index = u64::try_from(index).map_err(|_| Error::Overflow)?;
        let stride = u64::from(self.interval)
            .checked_mul(7)
            .ok_or(Error::Overflow)?;
        let stride = i64::try_from(stride).map_err(|_| Error::Overflow)?;
        let mut generated = 0u64;
        for weekday in weekdays {
            let offset = i64::from(*weekday) - i64::from(base_date.weekday());
            // Week zero starts at the Monday containing the base occurrence. A weekday
            // earlier than the base weekday first appears in the selected week after
            // one recurrence interval.
            let first_index = if offset < 0 { stride + offset } else { offset };
            let first_index = u64::try_from(first_index).map_err(|_| Error::Overflow)?;
            if first_index >= index {
                continue;
            }
            let stride = u64::try_from(stride).map_err(|_| Error::Overflow)?;
            let occurrences = (index - 1 - first_index) / stride + 1;
            generated = generated.checked_add(occurrences).ok_or(Error::Overflow)?;
        }
        Ok(generated)
    }

    fn monthly_generated_before(&self, base: OccurrenceKey, index: usize) -> Result<u64> {
        let base_date = local_of(base)?.date();
        let index = u64::try_from(index).map_err(|_| Error::Overflow)?;
        let base_month = u64::from(base_date.year() - 1) * 12 + u64::from(base_date.month() - 1);
        let step = u64::from(self.interval);
        let invalid = match base_date.day() {
            1..=28 => 0,
            29 => Self::non_leap_february_count(base_month, step, index),
            30 => Self::missing_month_count(base_month, step, index, &[1]),
            31 => Self::missing_month_count(base_month, step, index, &[1, 3, 5, 8, 10]),
            _ => return Err(Error::InvalidRecurrence),
        };
        index.checked_sub(invalid).ok_or(Error::Overflow)
    }

    fn missing_month_count(base_month: u64, step: u64, index: u64, missing: &[u64]) -> u64 {
        let period = 12 / gcd(step, 12);
        let full_periods = index / period;
        let remainder = index % period;
        let mut per_period = 0u64;
        let mut in_remainder = 0u64;
        for offset in 0..period {
            if missing.contains(&((base_month + step * offset) % 12)) {
                per_period += 1;
                if offset < remainder {
                    in_remainder += 1;
                }
            }
        }
        full_periods * per_period + in_remainder
    }

    fn non_leap_february_count(base_month: u64, step: u64, index: u64) -> u64 {
        let months_per_period = 12 / gcd(step, 12);
        let Some(first_index) =
            (0..months_per_period).find(|offset| (base_month + step * offset) % 12 == 1)
        else {
            return 0;
        };
        if index <= first_index {
            return 0;
        }
        let candidates = (index - 1 - first_index) / months_per_period + 1;
        let years_per_period = step * months_per_period / 12;
        let first_year = (base_month + step * first_index) / 12 + 1;
        let year_period = 400 / gcd(years_per_period, 400);
        let cycle_non_leap = (0..year_period)
            .filter(|offset| !is_leap_year_mod_400((first_year + years_per_period * offset) % 400))
            .count() as u64;
        let full_periods = candidates / year_period;
        let remainder = candidates % year_period;
        let remainder_non_leap = (0..remainder)
            .filter(|offset| !is_leap_year_mod_400((first_year + years_per_period * offset) % 400))
            .count() as u64;
        full_periods * cycle_non_leap + remainder_non_leap
    }

    fn keys(
        &self,
        base: OccurrenceKey,
        max_scan: usize,
        mut accept: impl FnMut(OccurrenceKey) -> Result<()>,
    ) -> Result<()> {
        self.keys_from(base, max_scan, 0, |key| {
            accept(key)?;
            Ok(false)
        })
    }

    fn keys_from(
        &self,
        base: OccurrenceKey,
        max_scan: usize,
        start_index: usize,
        mut accept: impl FnMut(OccurrenceKey) -> Result<bool>,
    ) -> Result<()> {
        self.validate(base)?;
        check_limit(max_scan)?;
        let start_index = start_index.min(max_scan);
        let mut generated = match self.bound {
            RecurrenceBound::Count(_) => self.generated_before(base, start_index)?,
            RecurrenceBound::Until(_) => 0,
        };
        if matches!(self.bound, RecurrenceBound::Count(count) if generated >= count) {
            return Ok(());
        }
        if let RecurrenceBound::Until(until) = self.bound {
            if start_index > 0 {
                let last_skipped = if start_index < max_scan {
                    start_index - 1
                } else {
                    max_scan - 1
                };
                let (probe, candidate) = match self.candidate(base, last_skipped as u64) {
                    Err(Error::InvalidDate | Error::Overflow) => return Ok(()),
                    result => result?,
                };
                if probe > until || candidate == Some(until) {
                    return Ok(());
                }
            }
        }
        for index in start_index..max_scan {
            if let RecurrenceBound::Count(count) = self.bound {
                if generated >= count {
                    return Ok(());
                }
            }
            let (probe, candidate) = match self.candidate(base, index as u64) {
                // Positive progress beyond the representable domain is necessarily
                // beyond an UNTIL in that same domain. COUNT still reports overflow.
                Err(Error::InvalidDate | Error::Overflow)
                    if matches!(self.bound, RecurrenceBound::Until(_)) =>
                {
                    return Ok(())
                }
                result => result?,
            };
            if let RecurrenceBound::Until(until) = self.bound {
                if probe > until {
                    return Ok(());
                }
            }
            if let Some(key) = candidate {
                generated = generated.checked_add(1).ok_or(Error::Overflow)?;
                if accept(key)? {
                    return Ok(());
                }
                match self.bound {
                    RecurrenceBound::Count(n) if generated >= n => return Ok(()),
                    RecurrenceBound::Until(until) if key == until => return Ok(()),
                    _ => {}
                }
            }
        }
        Err(Error::ScanLimitExceeded)
    }
    /// Validate all exception keys in one bounded scan, without timezone resolution.
    pub fn validate_exceptions(
        &self,
        base: OccurrenceKey,
        keys: BTreeSet<OccurrenceKey>,
    ) -> Result<()> {
        self.validate(base)?;
        if keys.is_empty() {
            return Ok(());
        }
        let mut remaining = keys;
        self.keys(base, 65_536, |k| {
            remaining.remove(&k);
            Ok(())
        })?;
        if remaining.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidException)
        }
    }
}

fn expansion_start_index(
    draft: &EventDraft,
    recurrence: &Recurrence,
    window: Interval,
    resolver: &dyn TimeZoneResolver,
    context: Option<&ZoneContext>,
    max_scan: usize,
) -> Option<usize> {
    let base = draft.schedule.key();
    let mut low = 0usize;
    let mut high = max_scan;
    while low < high {
        let middle = low + (high - low) / 2;
        let (probe, _) = recurrence
            .candidate(base, u64::try_from(middle).ok()?)
            .ok()?;
        let schedule = draft.schedule.shifted(probe, resolver).ok()?;
        let interval = schedule.resolve(resolver, context).ok()?;
        if interval.end() > window.start() {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Some(low)
}

fn emit_occurrence(
    result: &mut Vec<Occurrence>,
    limits: ExpansionLimits,
    original_key: OccurrenceKey,
    schedule: Schedule,
    interval: Interval,
    window: Interval,
) -> Result<()> {
    if interval.overlaps(window) {
        if result.len() == limits.max_output {
            return Err(Error::OutputLimitExceeded);
        }
        result.push(Occurrence {
            original_key,
            schedule,
            interval,
        });
    }
    Ok(())
}

/// Expand only the bounded subset; errors never masquerade as complete results.
/// COUNT includes valid base occurrences before exclusions. Query uses overlap.
pub fn expand(
    draft: &EventDraft,
    window: Interval,
    resolver: &dyn TimeZoneResolver,
    context: Option<&ZoneContext>,
    limits: ExpansionLimits,
) -> Result<Vec<Occurrence>> {
    limits.validate()?;
    draft.validate()?;
    let mut result = vec![];
    let mut emit = |key: OccurrenceKey, schedule: Schedule| -> Result<()> {
        let interval = schedule.resolve(resolver, context)?;
        emit_occurrence(&mut result, limits, key, schedule, interval, window)
    };
    if let Some(r) = &draft.recurrence {
        if draft.overrides.is_empty() {
            let start = expansion_start_index(draft, r, window, resolver, context, limits.max_scan)
                .unwrap_or(0);
            r.keys_from(draft.schedule.key(), limits.max_scan, start, |key| {
                if draft.exdates.contains(&key) {
                    return Ok(false);
                }
                let schedule = draft.schedule.shifted(key, resolver)?;
                let interval = schedule.resolve(resolver, context)?;
                emit_occurrence(&mut result, limits, key, schedule, interval, window)?;
                Ok(interval.start() >= window.end())
            })?;
            result.sort_by_key(|o| (o.interval.start(), o.original_key));
            return Ok(result);
        }
        let mut matched = BTreeSet::new();
        r.keys(draft.schedule.key(), limits.max_scan, |key| {
            matched.insert(key);
            if draft.exdates.contains(&key) {
                return Ok(());
            }
            let schedule = if let Some(replacement) = draft.overrides.get(&key) {
                replacement.clone()
            } else {
                draft.schedule.shifted(key, resolver)?
            };
            emit(key, schedule)
        })?;
        if draft
            .exdates
            .iter()
            .chain(draft.overrides.keys())
            .any(|k| !matched.contains(k))
        {
            return Err(Error::InvalidException);
        }
    } else {
        emit(draft.schedule.key(), draft.schedule.clone())?;
    }
    result.sort_by_key(|o| (o.interval.start(), o.original_key));
    Ok(result)
}

#[cfg(test)]
mod generated_count_tests {
    use super::*;

    fn reference_generated_before(
        recurrence: &Recurrence,
        base: OccurrenceKey,
        index: usize,
    ) -> u32 {
        let mut generated = 0;
        for index in 0..index {
            let (_, candidate) = recurrence.candidate(base, index as u64).unwrap();
            generated += u32::from(candidate.is_some());
        }
        generated
    }

    fn key(year: u16, month: u8, day: u8) -> OccurrenceKey {
        OccurrenceKey::Local(
            LocalDateTime::new(Date::new(year, month, day).unwrap(), 9, 0, 0, 0).unwrap(),
        )
    }

    #[test]
    fn weekly_generated_counts_match_the_selected_weeks_and_weekdays() {
        let weekday_sets = [
            BTreeSet::from([0, 1, 2, 3, 4, 5, 6]),
            BTreeSet::from([0, 2]),
            BTreeSet::from([6]),
            BTreeSet::from([1, 3, 5]),
        ];
        for base_day in 5..12 {
            let base = key(2026, 1, base_day);
            for interval in [1, 2, 3, 7, 8] {
                for weekdays in &weekday_sets {
                    let recurrence = Recurrence {
                        frequency: Frequency::Weekly {
                            weekdays: weekdays.clone(),
                        },
                        interval,
                        bound: RecurrenceBound::Count(65_536),
                    };
                    for index in [0, 1, 2, 6, 7, 8, 20, 101] {
                        assert_eq!(
                            recurrence.generated_before(base, index).unwrap(),
                            reference_generated_before(&recurrence, base, index),
                            "day offset {}, interval {interval}, weekdays {weekdays:?}, index {index}",
                            base_day - 5
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn monthly_generated_counts_skip_only_months_without_the_base_day() {
        for base in [
            key(2026, 1, 28),
            key(2026, 1, 30),
            key(2026, 1, 31),
            key(2023, 2, 28),
        ] {
            for interval in [1, 2, 5, 12, 36, 400] {
                let recurrence = Recurrence {
                    frequency: Frequency::Monthly,
                    interval,
                    bound: RecurrenceBound::Count(65_536),
                };
                for index in [0, 1, 2, 5, 11, 12, 13, 49, 199] {
                    assert_eq!(
                        recurrence.generated_before(base, index).unwrap(),
                        reference_generated_before(&recurrence, base, index),
                        "base {base:?}, interval {interval}, index {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn monthly_leap_day_counts_cover_non_leap_years_and_the_400_year_cycle() {
        let base = key(2024, 2, 29);
        let recurrence = Recurrence {
            frequency: Frequency::Monthly,
            interval: 12,
            bound: RecurrenceBound::Count(65_536),
        };
        for index in [0, 1, 2, 4, 25, 100, 400, 401, 1_001] {
            assert_eq!(
                recurrence.generated_before(base, index).unwrap(),
                reference_generated_before(&recurrence, base, index),
                "index {index}"
            );
        }
    }
}
