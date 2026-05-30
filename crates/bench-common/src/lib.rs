use std::time::Duration;

use clap::ValueEnum;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Mode {
    SingleConfig,
    AcceptorDefault,
    AcceptorSelected,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SingleConfig => "single-config",
            Self::AcceptorDefault => "acceptor-default",
            Self::AcceptorSelected => "acceptor-selected",
        }
    }
}

#[derive(Debug)]
pub struct Summary {
    pub samples: usize,
    pub min_us: u128,
    pub mean_us: u128,
    pub p50_us: u128,
    pub p95_us: u128,
    pub p99_us: u128,
    pub max_us: u128,
}

impl Summary {
    pub fn from_durations(durations: &[Duration]) -> Self {
        assert!(!durations.is_empty(), "at least one sample is required");

        let mut values = durations
            .iter()
            .map(Duration::as_micros)
            .collect::<Vec<_>>();
        values.sort_unstable();

        let samples = values.len();
        let sum = values.iter().sum::<u128>();

        Self {
            samples,
            min_us: values[0],
            mean_us: sum / samples as u128,
            p50_us: percentile(&values, 50),
            p95_us: percentile(&values, 95),
            p99_us: percentile(&values, 99),
            max_us: values[samples - 1],
        }
    }

    pub fn print_human(&self, label: &str) {
        println!("{label}");
        println!("samples: {}", self.samples);
        println!("min:     {} us", self.min_us);
        println!("mean:    {} us", self.mean_us);
        println!("p50:     {} us", self.p50_us);
        println!("p95:     {} us", self.p95_us);
        println!("p99:     {} us", self.p99_us);
        println!("max:     {} us", self.max_us);
    }

    pub fn print_csv(&self, label: &str) {
        println!("label,samples,min_us,mean_us,p50_us,p95_us,p99_us,max_us");
        println!(
            "{},{},{},{},{},{},{},{}",
            label,
            self.samples,
            self.min_us,
            self.mean_us,
            self.p50_us,
            self.p95_us,
            self.p99_us,
            self.max_us
        );
    }
}

fn percentile(values: &[u128], percentile: usize) -> u128 {
    let index = ((values.len() - 1) * percentile).div_ceil(100);
    values[index]
}
