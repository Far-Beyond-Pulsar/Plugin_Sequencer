//! The files a sequence names.

use crate::{Sequence, TrackData};

impl Sequence {
    /// The assets of its clips and the sequences it plays, as project paths:
    /// what has to ship with it. A take that is not the active one does not.
    pub fn files(&self) -> Vec<String> {
        let clips = self.tracks.iter().flat_map(|track| match &track.data {
            TrackData::Clips { clips, .. } => clips.as_slice(),
            _ => &[],
        });
        clips
            .map(|clip| &clip.asset)
            .chain(self.subsequences.iter().map(|sub| &sub.path))
            .filter(|path| !path.trim().is_empty())
            .cloned()
            .collect()
    }

    /// [`Self::files`] of the sequence file `bytes`; none when it is not one.
    pub fn files_in(bytes: &[u8]) -> Vec<String> {
        Self::from_json(bytes).map_or_else(|_| Vec::new(), |sequence| sequence.files())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_names_the_assets_of_its_clips_and_its_subsequences() {
        let mut sequence = Sequence::new("s");
        let clips = TrackData::Clips {
            driver: "audio".into(),
            clips: Vec::new(),
        };
        let track = sequence.add_track(0, clips);
        sequence.add_clip(track, "sounds/bell.wav", 0, 100).unwrap();
        sequence.add_clip(track, "", 200, 100);
        sequence.add_track(0, TrackData::Subtitles(Vec::new()));
        sequence.add_subsequence("cinematics/b.sequence", 0);
        let file = sequence.to_json().unwrap();
        assert_eq!(
            Sequence::files_in(file.as_bytes()),
            ["sounds/bell.wav", "cinematics/b.sequence"]
        );
        assert!(Sequence::files_in(b"not a sequence").is_empty());
    }
}
