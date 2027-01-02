//! Bridge native iOS audio streams to the portable Plasmo Voice runtime.
use crate::audio::VoiceAudio;
use crate::playback::VoicePlaybackResampler;
use horizon_voice_audio::AudioError;
use horizon_voice_runtime::{CapturePipelineError,VoiceCapturePipeline,VoiceTransmitGate};
use horizon_voice_session::VoiceSession;
use horizon_voice_udp::UdpVoiceTransport;

#[derive(Debug)]
pub enum VoiceBridgeError { Capture(CapturePipelineError), Playback(AudioError), InvalidFormat(&'static str) }
impl std::fmt::Display for VoiceBridgeError {
 fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{match self{
  Self::Capture(e)=>write!(f,"iOS voice capture pipeline: {e}"),
  Self::Playback(e)=>write!(f,"iOS playback conversion: {e}"),
  Self::InvalidFormat(m)=>f.write_str(m)
 }}
}
impl std::error::Error for VoiceBridgeError {}
impl From<CapturePipelineError> for VoiceBridgeError{fn from(v:CapturePipelineError)->Self{Self::Capture(v)}}
impl From<AudioError> for VoiceBridgeError{fn from(v:AudioError)->Self{Self::Playback(v)}}

pub fn create_capture_pipeline(audio:&VoiceAudio,output_channels:u8)->Result<VoiceCapturePipeline,VoiceBridgeError>{
 let format=audio.input_format();
 let channels=u8::try_from(format.channels).map_err(|_|VoiceBridgeError::InvalidFormat("iOS input channel count is too large"))?;
 if channels==0||channels>2{return Err(VoiceBridgeError::InvalidFormat("Plasmo capture currently supports mono/stereo iOS input"));}
 VoiceCapturePipeline::new(format.sample_rate,channels,output_channels).map_err(Into::into)
}

pub fn capture_and_send(
 audio:&mut VoiceAudio,pipeline:&mut VoiceCapturePipeline,gate:&VoiceTransmitGate,
 transport:&UdpVoiceTransport,session:&VoiceSession,activation_id:[u8;16],
 distance:i16,timestamp_ms:i64,max_samples:usize
)->Result<usize,VoiceBridgeError>{
 let pcm=audio.read_capture(max_samples);
 if pcm.is_empty(){return Ok(0);}
 pipeline.process_and_send_gated(gate,&pcm,transport,session,activation_id,distance,timestamp_ms).map_err(Into::into)
}

/// Create one streaming converter per active Plasmo source. Recreate it after
/// the server format or iOS output route changes.
pub fn create_playback_resampler(
 audio:&VoiceAudio,input_sample_rate:u32,input_channels:u8
)->Result<VoicePlaybackResampler,VoiceBridgeError>{
 let output=audio.output_format();
 let output_channels=u8::try_from(output.channels).map_err(|_|VoiceBridgeError::InvalidFormat("iOS output channel count is too large"))?;
 VoicePlaybackResampler::new(input_sample_rate,input_channels,output.sample_rate,output_channels).map_err(Into::into)
}

/// Convert one decoded source frame on the voice worker and queue the native PCM.
pub fn queue_decoded_frame(
 audio:&mut VoiceAudio,resampler:&mut VoicePlaybackResampler,pcm:&[f32]
)->Result<(),VoiceBridgeError>{
 let converted=resampler.process(pcm)?;
 audio.queue_playback(&converted);
 Ok(())
}
