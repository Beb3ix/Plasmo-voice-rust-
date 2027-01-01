//! iOS CoreAudio streams backed by lock-free bounded PCM rings.
use crate::ring::{self, Consumer, Producer};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
// Keep at most 250 ms of queued audio to limit stale voice latency.
const QUEUE_DIVISOR: usize = 4;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat { pub sample_rate: u32, pub channels: u16 }
#[derive(Debug)]
pub enum VoiceAudioError { NoInputDevice, NoOutputDevice, UnsupportedInputFormat(SampleFormat), UnsupportedOutputFormat(SampleFormat), Device(String), Stream(String) }
impl std::fmt::Display for VoiceAudioError {
 fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { match self {
 Self::NoInputDevice=>f.write_str("iOS did not expose a microphone input device"),
 Self::NoOutputDevice=>f.write_str("iOS did not expose an audio output device"),
 Self::UnsupportedInputFormat(v)=>write!(f,"unsupported iOS microphone sample format: {v:?}"),
 Self::UnsupportedOutputFormat(v)=>write!(f,"unsupported iOS speaker sample format: {v:?}"),
 Self::Device(v)|Self::Stream(v)=>f.write_str(v) } }
}
impl std::error::Error for VoiceAudioError {}
pub struct VoiceAudio { input:Stream, output:Stream, capture:Consumer, playback:Producer, input_format:AudioFormat, output_format:AudioFormat }
impl VoiceAudio {
 pub fn open()->Result<Self,VoiceAudioError>{
  let host=cpal::default_host();
  let input_device=host.default_input_device().ok_or(VoiceAudioError::NoInputDevice)?;
  let output_device=host.default_output_device().ok_or(VoiceAudioError::NoOutputDevice)?;
  let input_supported=input_device.default_input_config().map_err(|e|VoiceAudioError::Device(e.to_string()))?;
  let output_supported=output_device.default_output_config().map_err(|e|VoiceAudioError::Device(e.to_string()))?;
  if input_supported.sample_format()!=SampleFormat::F32{return Err(VoiceAudioError::UnsupportedInputFormat(input_supported.sample_format()));}
  if output_supported.sample_format()!=SampleFormat::F32{return Err(VoiceAudioError::UnsupportedOutputFormat(output_supported.sample_format()));}
  let input_config=input_supported.config(); let output_config=output_supported.config();
  let input_format=AudioFormat{sample_rate:input_config.sample_rate.0,channels:input_config.channels};
  let output_format=AudioFormat{sample_rate:output_config.sample_rate.0,channels:output_config.channels};
  if input_format.sample_rate==0||input_format.channels==0||output_format.sample_rate==0||output_format.channels==0{return Err(VoiceAudioError::Device("iOS returned an invalid audio format".into()));}
  let (mut capture_writer,capture)=ring::bounded(input_format.sample_rate as usize*input_format.channels as usize/QUEUE_DIVISOR);
  let (playback,mut playback_reader)=ring::bounded(output_format.sample_rate as usize*output_format.channels as usize/QUEUE_DIVISOR);
  let input=input_device.build_input_stream(&input_config,move|samples:&[f32],_|{let _=capture_writer.push(samples);},|e|eprintln!("TAD Voice iOS microphone stream error: {e}"),None).map_err(|e|VoiceAudioError::Stream(e.to_string()))?;
  let output=output_device.build_output_stream(&output_config,move|samples:&mut[f32],_|{let read=playback_reader.pop(samples);samples[read..].fill(0.0);},|e|eprintln!("TAD Voice iOS speaker stream error: {e}"),None).map_err(|e|VoiceAudioError::Stream(e.to_string()))?;
  input.play().map_err(|e|VoiceAudioError::Stream(e.to_string()))?; output.play().map_err(|e|VoiceAudioError::Stream(e.to_string()))?;
  Ok(Self{input,output,capture,playback,input_format,output_format})
 }
 pub fn input_format(&self)->AudioFormat{self.input_format}
 pub fn output_format(&self)->AudioFormat{self.output_format}
 pub fn read_capture(&mut self,max_samples:usize)->Vec<f32>{let count=max_samples.min(self.capture.len());let mut out=vec![0.0;count];let read=self.capture.pop(&mut out);out.truncate(read);out}
 pub fn queue_playback(&mut self,samples:&[f32]){let _=self.playback.push(samples);}
 pub fn clear_playback(&mut self) { self.playback.request_clear(); }
 pub fn is_open(&self)->bool{let _=(&self.input,&self.output);true}
}
