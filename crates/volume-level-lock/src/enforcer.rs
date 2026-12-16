#![cfg(windows)]

use std::sync::{
  atomic::{AtomicU32, Ordering},
  mpsc::Sender,
  Arc,
};

use anyhow::Result;
use windows::{
  core::{implement, Result as WinResult, GUID, PCWSTR},
  Win32::{
    Foundation::PROPERTYKEY,
    Media::Audio::{
      eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow,
      ERole,
      Endpoints::{
        IAudioEndpointVolume, IAudioEndpointVolumeCallback,
        IAudioEndpointVolumeCallback_Impl,
      },
      IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
      MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE,
    },
    System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
  },
};

use crate::wake_main_thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFlow {
  Input,
  Output,
}

impl AudioFlow {
  fn data_flow(self) -> EDataFlow {
    match self {
      Self::Input => eCapture,
      Self::Output => eRender,
    }
  }
}

const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];
const VOLUME_EPSILON: f32 = 0.005;

fn target_scalar(percent: u32) -> f32 {
  (percent as f32 / 100.0).clamp(0.0, 1.0)
}

fn is_drifted(current: f32, target: f32) -> bool {
  (current - target).abs() > VOLUME_EPSILON
}

fn enforce(endpoint: &IAudioEndpointVolume, target: f32, context_guid: &GUID) {
  // SAFETY: `endpoint` is a live interface owned by the caller, and this
  // getter only reads from it.
  let drifted = match unsafe { endpoint.GetMasterVolumeLevelScalar() } {
    Ok(current) => is_drifted(current, target),
    // A level that cannot be read counts as drift, so the write below
    // re-establishes the target.
    Err(_) => true,
  };

  if drifted {
    // SAFETY: as in the read above, plus `context_guid` only tags the
    // change so our own notification callback can recognise and ignore
    // it. Both stay alive across the call.
    unsafe {
      let _ = endpoint.SetMasterVolumeLevelScalar(target, context_guid);
    }
  }
}

pub struct AudioEnforcer {
  flow: AudioFlow,
  target: Arc<AtomicU32>,
  enumerator: IMMDeviceEnumerator,
  notification_client: Option<IMMNotificationClient>,
  bindings: [Option<AudioBinding>; ROLES.len()],
  context_guid: GUID,
  rebind_tx: Sender<(AudioFlow, ERole)>,
  main_thread_id: u32,
}

struct AudioBinding {
  endpoint: IAudioEndpointVolume,
  callback: IAudioEndpointVolumeCallback,
}

impl Drop for AudioBinding {
  fn drop(&mut self) {
    // SAFETY: `self.endpoint` is the live interface this binding holds,
    // and `self.callback` is the interface it was registered with, so
    // this only unregisters that pair. Both are alive here and the
    // endpoint refuses the call once it is shutting down.
    unsafe {
      let _ = self.endpoint.UnregisterControlChangeNotify(&self.callback);
    }
  }
}

impl Drop for AudioEnforcer {
  fn drop(&mut self) {
    self.disable();
  }
}

impl AudioEnforcer {
  pub fn new(
    flow: AudioFlow,
    target: u32,
    rebind_tx: Sender<(AudioFlow, ERole)>,
    main_thread_id: u32,
  ) -> Result<Self> {
    // SAFETY: `MMDeviceEnumerator` is a registered in-process COM class
    // and needs no outer IUnknown, so `None` is correct here.
    let enumerator: IMMDeviceEnumerator = unsafe {
      CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?
    };
    let context_guid = GUID::new()?;
    Ok(Self {
      flow,
      target: Arc::new(AtomicU32::new(target)),
      enumerator,
      notification_client: None,
      bindings: Default::default(),
      context_guid,
      rebind_tx,
      main_thread_id,
    })
  }

  pub fn set_target(&mut self, target: u32) {
    let prev = self.target.swap(target, Ordering::Relaxed);
    if prev != target && self.notification_client.is_some() {
      let scalar = target_scalar(target);
      for binding in self.bindings.iter().flatten() {
        enforce(&binding.endpoint, scalar, &self.context_guid);
      }
    }
  }

  pub fn enable(&mut self) -> Result<()> {
    if self.notification_client.is_some() {
      return Ok(());
    }

    // Setup device notification client to detect default device changes.
    let client_interface: IMMNotificationClient = DeviceNotificationClient {
      flow: self.flow,
      rebind_tx: self.rebind_tx.clone(),
      main_thread_id: self.main_thread_id,
    }
    .into();
    // SAFETY: `client_interface` is a live COM interface, and
    // `self.enumerator` is the enumerator that owns the registration
    // list. The field keeps the client alive until `disable` unregisters
    // it, which is what keeps the callback from outliving this struct.
    unsafe {
      self
        .enumerator
        .RegisterEndpointNotificationCallback(&client_interface)?;
    }
    self.notification_client = Some(client_interface);

    // Bind and enforce existing active endpoints.
    for &role in &ROLES {
      let _ = self.bind_role(role);
    }

    Ok(())
  }

  pub fn disable(&mut self) {
    // A missing client means `enable` never completed, so there is
    // nothing registered to undo.
    let Some(client) = self.notification_client.take() else {
      return;
    };

    // SAFETY: `client` is the exact interface registered in `enable` and
    // `self.enumerator` is the same enumerator, so this only reverses
    // that registration.
    unsafe {
      let _ = self
        .enumerator
        .UnregisterEndpointNotificationCallback(&client);
    }

    // Drop all bindings (unregisters each endpoint's notify callback).
    self.bindings = Default::default();
  }

  pub fn rebind_role(&mut self, role: ERole) {
    if self.notification_client.is_some() {
      let _ = self.bind_role(role);
    }
  }

  fn bind_role(&mut self, role: ERole) -> Result<()> {
    let Some(slot) = ROLES.iter().position(|&known| known == role) else {
      return Ok(());
    };
    // Drop the existing binding for this slot, if any (triggers Drop,
    // which unregisters its notify callback).
    self.bindings[slot] = None;

    // SAFETY: the enumerator and the returned default device are live
    // COM interfaces, and the device only hands out an activated volume
    // interface that this function immediately registers and keeps
    // alive through the stored binding.
    unsafe {
      let default_device = self
        .enumerator
        .GetDefaultAudioEndpoint(self.flow.data_flow(), role)?;
      let endpoint: IAudioEndpointVolume =
        default_device.Activate(CLSCTX_INPROC_SERVER, None)?;

      let callback: IAudioEndpointVolumeCallback = VolumeNotificationCallback {
        endpoint: endpoint.clone(),
        target: self.target.clone(),
        context_guid: self.context_guid,
      }
      .into();
      endpoint.RegisterControlChangeNotify(&callback)?;

      let target = target_scalar(self.target.load(Ordering::Relaxed));
      enforce(&endpoint, target, &self.context_guid);
      self.bindings[slot] = Some(AudioBinding { endpoint, callback });
    }

    Ok(())
  }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeNotificationCallback {
  endpoint: IAudioEndpointVolume,
  target: Arc<AtomicU32>,
  context_guid: GUID,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeNotificationCallback_Impl {
  fn OnNotify(
    &self,
    notification_data_ptr: *mut AUDIO_VOLUME_NOTIFICATION_DATA,
  ) -> WinResult<()> {
    if notification_data_ptr.is_null() {
      return Ok(());
    }
    // SAFETY: the null check above rules out a null pointer, and the
    // COM contract documents this callback's parameter as a pointer to a
    // live `AUDIO_VOLUME_NOTIFICATION_DATA` valid for the call.
    let data = unsafe { &*notification_data_ptr };
    // Ignore changes triggered by ourselves.
    if data.guidEventContext == self.context_guid {
      return Ok(());
    }

    // Use `fMasterVolume` from the notification directly to avoid an
    // extra COM read round-trip, and skip mute-only or in-range events.
    let target = target_scalar(self.target.load(Ordering::Relaxed));
    if !is_drifted(data.fMasterVolume, target) {
      return Ok(());
    }

    // SAFETY: `self.endpoint` is a live interface owned by this callback,
    // and `self.context_guid` stays alive across the call.
    unsafe {
      let _ = self
        .endpoint
        .SetMasterVolumeLevelScalar(target, &self.context_guid);
    }

    Ok(())
  }
}

#[implement(IMMNotificationClient)]
struct DeviceNotificationClient {
  flow: AudioFlow,
  rebind_tx: Sender<(AudioFlow, ERole)>,
  main_thread_id: u32,
}

impl IMMNotificationClient_Impl for DeviceNotificationClient_Impl {
  fn OnDeviceStateChanged(
    &self,
    _device_id_ptr: &PCWSTR,
    _new_state: DEVICE_STATE,
  ) -> WinResult<()> {
    Ok(())
  }

  fn OnDeviceAdded(&self, _device_id_ptr: &PCWSTR) -> WinResult<()> {
    Ok(())
  }

  fn OnDeviceRemoved(&self, _device_id_ptr: &PCWSTR) -> WinResult<()> {
    Ok(())
  }

  fn OnDefaultDeviceChanged(
    &self,
    flow: EDataFlow,
    role: ERole,
    _default_device_id_ptr: &PCWSTR,
  ) -> WinResult<()> {
    if flow == self.flow.data_flow() && ROLES.contains(&role) {
      let _ = self.rebind_tx.send((self.flow, role));
      wake_main_thread(self.main_thread_id);
    }
    Ok(())
  }

  fn OnPropertyValueChanged(
    &self,
    _device_id_ptr: &PCWSTR,
    _key: &PROPERTYKEY,
  ) -> WinResult<()> {
    Ok(())
  }
}
