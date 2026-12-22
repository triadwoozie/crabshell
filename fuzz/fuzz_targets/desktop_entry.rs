#![no_main]
#![forbid(unsafe_code)]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
  crabshell_services::fuzz::desktop_entry(data);
});
