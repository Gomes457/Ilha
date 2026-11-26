use std::{mem::size_of, sync::{Arc, Mutex}, thread, time::Duration};
use windows::core::w;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Copy, Default)]
pub struct Usage {
    pub ram: Option<f32>,
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
}

pub fn start() -> Arc<Mutex<Usage>> {
    let usage = Arc::new(Mutex::new(Usage::default()));
    let worker_usage = usage.clone();
    let _ = thread::spawn(move || {
        let mut sampler = Sampler::new();
        loop {
            *worker_usage.lock().unwrap() = sampler.sample();
            thread::sleep(Duration::from_secs(1));
        }
    });
    usage
}

struct Sampler {
    cpu: CpuCounter,
    gpu: Option<GpuCounter>,
}

impl Sampler {
    fn new() -> Self {
        Self { cpu: CpuCounter::default(), gpu: GpuCounter::new() }
    }

    fn sample(&mut self) -> Usage {
        Usage {
            ram: memory_usage(),
            cpu: self.cpu.usage(),
            gpu: self.gpu.as_ref().and_then(GpuCounter::usage),
        }
    }
}

#[derive(Default)]
struct CpuCounter {
    previous: Option<(u64, u64)>,
}

impl CpuCounter {
    fn usage(&mut self) -> Option<f32> {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
        let idle = filetime(idle);
        let total = filetime(kernel).saturating_add(filetime(user));
        let previous = self.previous.replace((total, idle));
        previous.and_then(|(old_total, old_idle)| cpu_usage_percent(total.saturating_sub(old_total), idle.saturating_sub(old_idle)))
    }
}

fn filetime(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime as u32) << 32) | u64::from(time.dwLowDateTime)
}

fn cpu_usage_percent(total_delta: u64, idle_delta: u64) -> Option<f32> {
    (total_delta > 0).then(|| (total_delta.saturating_sub(idle_delta) as f64 * 100.0 / total_delta as f64) as f32)
}

fn memory_usage() -> Option<f32> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut status).ok()? };
    Some(status.dwMemoryLoad.min(100) as f32)
}

struct GpuCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl GpuCounter {
    fn new() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            Some(Self { query, counter })
        }
    }

    fn usage(&self) -> Option<f32> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut bytes, mut count) = (0, 0);
            let status = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None);
            if status != PDH_MORE_DATA || bytes == 0 {
                return None;
            }
            let item_size = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut items = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(item_size)];
            let mut capacity = (items.len() * item_size) as u32;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut capacity, &mut count, Some(items.as_mut_ptr())) != 0 {
                return None;
            }
            max_gpu_engine_usage(items.iter().take(count as usize).filter_map(|item| {
                matches!(item.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
                    .then(|| item.FmtValue.Anonymous.doubleValue)
            }))
        }
    }
}

impl Drop for GpuCounter {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn max_gpu_engine_usage(values: impl IntoIterator<Item = f64>) -> Option<f32> {
    values.into_iter().filter(|value| value.is_finite()).map(|value| value.clamp(0.0, 100.0) as f32).max_by(f32::total_cmp)
}

#[cfg(test)]
mod tests {
    use super::{cpu_usage_percent, max_gpu_engine_usage};

    #[test]
    fn cpu_usage_excludes_idle_time_and_handles_empty_samples() {
        assert_eq!(cpu_usage_percent(200, 100), Some(50.0));
        assert_eq!(cpu_usage_percent(0, 0), None);
        assert_eq!(cpu_usage_percent(100, 120), Some(0.0));
    }

    #[test]
    fn gpu_usage_uses_the_busiest_engine_and_ignores_invalid_values() {
        assert_eq!(max_gpu_engine_usage([10.0, 75.0, f64::NAN, 150.0]), Some(100.0));
        assert_eq!(max_gpu_engine_usage([f64::NAN, f64::NEG_INFINITY]), None);
    }
}
