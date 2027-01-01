use crate::native::Apartment;
use ::windows::{
    core::BSTR,
    Win32::{
        Globalization::LCIDToLocaleName,
        Media::Speech::{
            ISpeechObjectToken, ISpeechVoice, SVSFIsNotXML, SVSFPurgeBeforeSpeak, SVSFlagsAsync,
            SpVoice, SpeechVoiceSpeakFlags,
        },
        System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
    },
};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Engine {
    speaker: ISpeechVoice,
    voices: Vec<(String, ISpeechObjectToken)>,
    // Release every SAPI object before uninitializing its COM apartment.
    _apartment: Apartment,
}

fn locale(token: &ISpeechObjectToken) -> Option<String> {
    let code = unsafe { token.GetAttribute(&BSTR::from("Language")) }
        .ok()?
        .to_string();
    let id = u32::from_str_radix(code.split(';').next()?, 16).ok()?;
    let mut name = [0; 85];
    let len = unsafe { LCIDToLocaleName(id, Some(&mut name), 0) };
    (len > 1).then(|| String::from_utf16_lossy(&name[..len as usize - 1]))
}

impl Engine {
    pub(super) fn open() -> Option<Self> {
        let apartment = Apartment::open().ok()?;
        unsafe {
            let speaker: ISpeechVoice =
                CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER).ok()?;
            let default = speaker.Voice().ok()?;
            let mut voices = vec![(locale(&default).unwrap_or_default(), default)];
            let list = speaker.GetVoices(&BSTR::new(), &BSTR::new()).ok()?;
            for i in 0..list.Count().ok()? {
                let Ok(token) = list.Item(i) else { continue };
                if let Some(tag) = locale(&token) {
                    if !voices.iter().any(|(lang, _)| lang == &tag) {
                        voices.push((tag, token));
                    }
                }
            }
            Some(Self {
                speaker,
                voices,
                _apartment: apartment,
            })
        }
    }

    pub(super) fn languages(&self) -> Vec<String> {
        self.voices.iter().map(|(lang, _)| lang.clone()).collect()
    }

    pub(super) fn play(&mut self, voice: usize, text: &str, cancel: &AtomicBool) -> bool {
        let flags =
            SpeechVoiceSpeakFlags(SVSFlagsAsync.0 | SVSFPurgeBeforeSpeak.0 | SVSFIsNotXML.0);
        unsafe {
            if self.speaker.putref_Voice(&self.voices[voice].1).is_err()
                || cancel.load(Ordering::Acquire)
            {
                return false;
            }
            // Treat even XML-looking clipboard or QR contents as literal text.
            if self.speaker.Speak(&BSTR::from(text), flags).is_err() {
                return false;
            }
            while !cancel.load(Ordering::Acquire) {
                match self.speaker.WaitUntilDone(25) {
                    Ok(done) if done.0 != 0 => {
                        return self
                            .speaker
                            .Status()
                            .and_then(|status| status.LastHResult())
                            .is_ok_and(|hr| hr >= 0)
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let _ = self.speaker.Speak(&BSTR::new(), flags);
            false
        }
    }
}
