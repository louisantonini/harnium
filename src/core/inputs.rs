use super::Inputs;

impl From<clap::ArgMatches> for Inputs {
    fn from(mut parsed: clap::ArgMatches) -> Self {
        let mut inputs = Self::default();
        for key in parsed.ids().map(ToString::to_string).collect::<Vec<_>>() {
            if let Ok(Some(value)) = parsed.try_remove_one::<bool>(&key) {
                if value {
                    inputs.flags.insert(key);
                }
            } else if let Ok(Some(number)) = parsed.try_remove_one::<usize>(&key) {
                inputs.numbers.insert(key, number);
            } else if let Some(values) = parsed.remove_many::<String>(&key) {
                inputs.values.insert(key, values.collect());
            }
        }
        inputs
    }
}
