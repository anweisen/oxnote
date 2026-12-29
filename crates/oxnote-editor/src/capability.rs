//! What a system does not report to its host. The contract cases (`contracts/*.json`) name what they need (`needs`), and
//! a host may skip only a case whose need [`missing`] says it lacks.

/// Something not every system reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Need {
  /// What the pen itself says about its buttons, beside the flags of the pointer.
  PenReport,
  /// Events with a time that a test chooses.
  EventTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Host {
  /// The desktop app; its tests put events in through the automation channel, on every system.
  Desktop,
  Web,
}

impl Host {
  pub const ALL: [Host; 2] = [Host::Desktop, Host::Web];

  pub fn name(self) -> &'static str {
    match self {
      Host::Desktop => "desktop",
      Host::Web => "web",
    }
  }
}

impl Need {
  pub const ALL: [Need; 2] = [Need::PenReport, Need::EventTime];

  /// As the contract files write it.
  pub fn name(self) -> &'static str {
    match self {
      Need::PenReport => "pen-report",
      Need::EventTime => "event-time",
    }
  }

  pub fn named(name: &str) -> Option<Need> {
    Need::ALL.into_iter().find(|n| n.name() == name)
  }
}

/// Why `host` lacks `need`; `None` if it has it.
pub fn missing(host: Host, need: Need) -> Option<&'static str> {
  match (host, need) {
    (Host::Desktop, _) | (Host::Web, Need::EventTime) => None,
    (Host::Web, Need::PenReport) => Some("browsers offer the other collections of the device over WebHID, not the pen"),
  }
}
