//! Opt-in raw retention and literal query interception before emulator processing.

use std::collections::VecDeque;

use crate::api::{QueryResponse, RawOutput, TerminalOptions, TuiTestError};
use alacritty_terminal::vte::{Params, Parser, Perform};

#[derive(Default)]
pub(crate) struct SynchronizedOutput {
    parser: Parser,
    active: bool,
}

impl SynchronizedOutput {
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        struct Modes<'a>(&'a mut bool);
        impl Perform for Modes<'_> {
            fn csi_dispatch(
                &mut self,
                params: &Params,
                intermediates: &[u8],
                ignore: bool,
                action: char,
            ) {
                if !ignore
                    && intermediates == b"?"
                    && matches!(action, 'h' | 'l')
                    && params.iter().any(|param| param == [2026])
                {
                    *self.0 = action == 'h';
                }
            }

            fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
                if !ignore && intermediates.is_empty() && byte == b'c' {
                    *self.0 = false;
                }
            }
        }
        self.parser.advance(&mut Modes(&mut self.active), bytes);
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }
}

pub(crate) struct RawCapture {
    limit: usize,
    end: u64,
    bytes: VecDeque<u8>,
}

impl RawCapture {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            end: 0,
            bytes: VecDeque::new(),
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        if self.limit == 0 {
            return;
        }
        self.end = self
            .end
            .checked_add(bytes.len() as u64)
            .expect("PTY byte offset overflow");
        if bytes.len() >= self.limit {
            self.bytes.clear();
            self.bytes.extend(&bytes[bytes.len() - self.limit..]);
        } else {
            let remove = self
                .bytes
                .len()
                .saturating_add(bytes.len())
                .saturating_sub(self.limit);
            self.bytes.drain(..remove);
            self.bytes.extend(bytes);
        }
    }

    pub(crate) fn read(&self, after: u64) -> Result<RawOutput, TuiTestError> {
        if self.limit == 0 {
            return Err(TuiTestError::usage("raw output capture is disabled"));
        }
        if after > self.end {
            return Err(TuiTestError::usage(
                "raw output offset exceeds the current end",
            ));
        }
        let retained_start = self.end - self.bytes.len() as u64;
        let start = after.max(retained_start);
        Ok(RawOutput {
            start,
            end: self.end,
            data: self
                .bytes
                .iter()
                .skip((start - retained_start) as usize)
                .copied()
                .collect(),
        })
    }
}

pub(crate) struct QueryFilter {
    rules: Vec<QueryResponse>,
    indices: Vec<usize>,
    pending: Vec<u8>,
}

impl TerminalOptions {
    pub(crate) fn validate(&self) -> Result<(), TuiTestError> {
        for (index, rule) in self.query_responses.iter().enumerate() {
            if rule.query.is_empty() || rule.responses.is_empty() {
                return Err(TuiTestError::usage(
                    "query rules need a nonempty query and response list",
                ));
            }
            // Reject substring matches and suffix/prefix overlap. No precedence or
            // read boundary can then change which literal rule consumes a query.
            for other in &self.query_responses[..index] {
                let a = rule.query.as_bytes();
                let b = other.query.as_bytes();
                let overlap = a.windows(b.len()).any(|part| part == b)
                    || b.windows(a.len()).any(|part| part == a)
                    || (1..=a.len().min(b.len())).any(|len| {
                        a[a.len() - len..] == b[..len] || b[b.len() - len..] == a[..len]
                    });
                if overlap {
                    return Err(TuiTestError::usage("query rules must not overlap"));
                }
            }
        }
        if let Some(size) = self.cell_pixel_size {
            if size.width == 0 || size.height == 0 {
                return Err(TuiTestError::usage(
                    "cell pixel dimensions must be greater than zero",
                ));
            }
        }
        Ok(())
    }
}

impl QueryFilter {
    pub(crate) fn new(rules: Vec<QueryResponse>) -> Self {
        let indices = vec![0; rules.len()];
        Self {
            rules,
            indices,
            pending: Vec::new(),
        }
    }

    /// Drain native replies before each intercepted query, in stream order.
    /// Keep only an incomplete query prefix between reads.
    pub(crate) fn feed(
        &mut self,
        bytes: &[u8],
        mut process: impl FnMut(&[u8]) -> Vec<u8>,
    ) -> Vec<u8> {
        if self.rules.is_empty() {
            return process(bytes);
        }
        self.pending.extend_from_slice(bytes);
        let mut output = Vec::new();
        let mut replies = Vec::new();
        let mut consumed = 0;
        while consumed < self.pending.len() {
            let tail = &self.pending[consumed..];
            if let Some(index) = self
                .rules
                .iter()
                .position(|rule| tail.starts_with(rule.query.as_bytes()))
            {
                replies.extend(process(&output));
                output.clear();
                let rule = &self.rules[index];
                replies.extend_from_slice(rule.responses[self.indices[index]].as_bytes());
                self.indices[index] = (self.indices[index] + 1).min(rule.responses.len() - 1);
                consumed += rule.query.len();
            } else if self
                .rules
                .iter()
                .any(|rule| rule.query.as_bytes().starts_with(tail))
            {
                break;
            } else {
                output.push(tail[0]);
                consumed += 1;
            }
        }
        self.pending.drain(..consumed);
        replies.extend(process(&output));
        replies
    }

    pub(crate) fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filtered(filter: &mut QueryFilter, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut output = Vec::new();
        let replies = filter.feed(bytes, |bytes| {
            output.extend_from_slice(bytes);
            Vec::new()
        });
        (output, replies)
    }

    #[test]
    fn raw_capture_reports_loss_and_reads_without_consuming() {
        let mut capture = RawCapture::new(4);
        capture.feed(b"\xff\x1b[31m");
        let expected = RawOutput {
            start: 2,
            end: 6,
            data: b"[31m".to_vec(),
        };
        assert_eq!(capture.read(0).unwrap(), expected);
        assert_eq!(capture.read(0).unwrap(), expected);
        assert_eq!(capture.read(4).unwrap().data, b"1m");
        assert_eq!(capture.read(6).unwrap().data, b"");
        assert!(capture.read(7).is_err());
        assert!(RawCapture::new(0).read(0).is_err());
        assert_eq!(RawCapture::new(4).read(0).unwrap().end, 0);
    }

    #[test]
    fn split_adjacent_queries_and_repeated_final_response() {
        let mut filter = QueryFilter::new(vec![QueryResponse {
            query: "\x1b[?u".into(),
            responses: vec!["".into(), "reply".into()],
        }]);
        assert_eq!(
            filtered(&mut filter, b"before\x1b["),
            (b"before".to_vec(), vec![])
        );
        assert_eq!(
            filtered(&mut filter, b"?u\x1b[?u\x1b[?uafter"),
            (b"after".to_vec(), b"replyreply".to_vec())
        );
        assert_eq!(filtered(&mut filter, b"\x1b["), (vec![], vec![]));
        assert_eq!(filter.finish(), b"\x1b[");
    }

    #[test]
    fn rejects_ambiguous_rules() {
        for queries in [
            vec![""],
            vec!["abc", "abc"],
            vec!["abc", "bc"],
            vec!["abc", "cde"],
        ] {
            let options = TerminalOptions {
                query_responses: queries
                    .into_iter()
                    .map(|query| QueryResponse {
                        query: query.into(),
                        responses: vec!["".into()],
                    })
                    .collect(),
                ..Default::default()
            };
            assert!(options.validate().is_err());
        }
        assert!(TerminalOptions {
            query_responses: vec![QueryResponse {
                query: "a".into(),
                responses: vec![]
            }],
            ..Default::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn capability_literals_work_at_every_byte_boundary() {
        let queries = [
            "\x1b[?u",
            "\x1b[c",
            "\x1b[16t",
            "\x1b[14t",
            "\x1b]10;?\x07",
            "\x1b]11;?\x1b\\",
        ];
        let rules: Vec<_> = queries
            .iter()
            .enumerate()
            .map(|(index, query)| QueryResponse {
                query: (*query).into(),
                responses: vec![format!("reply-{index}")],
            })
            .collect();
        let stream = format!("before{}after", queries.join(""));
        let expected = (0..queries.len())
            .map(|index| format!("reply-{index}"))
            .collect::<String>();
        for boundary in 0..=stream.len() {
            let mut filter = QueryFilter::new(rules.clone());
            let (mut output, mut replies) = filtered(&mut filter, &stream.as_bytes()[..boundary]);
            let (rest, more_replies) = filtered(&mut filter, &stream.as_bytes()[boundary..]);
            output.extend(rest);
            replies.extend(more_replies);
            assert_eq!(output, b"beforeafter", "boundary {boundary}");
            assert_eq!(replies, expected.as_bytes(), "boundary {boundary}");
            assert!(filter.finish().is_empty());
        }
    }

    #[test]
    fn synchronized_output_tracks_split_csi_but_not_osc_text() {
        let mut tracker = SynchronizedOutput::default();
        tracker.feed(b"\x1b[?20");
        assert!(!tracker.active());
        tracker.feed(b"26hframe");
        assert!(tracker.active());
        tracker.feed(b"\x1b[?2026l");
        assert!(!tracker.active());
        tracker.feed(b"\x1b]title;[?2026h\x07");
        assert!(!tracker.active());
        tracker.feed(b"\x1b[?25;2026h");
        assert!(tracker.active());
        tracker.feed(b"\x1b[?2026;25l");
        assert!(!tracker.active());
    }

    #[test]
    fn pixel_dimensions_reject_overflow() {
        use crate::api::CellPixelSize;
        use crate::terminal::pty::pixel_size;
        assert_eq!(pixel_size(80, 24, None).unwrap(), (0, 0));
        assert_eq!(
            pixel_size(
                80,
                24,
                Some(CellPixelSize {
                    width: 8,
                    height: 16
                })
            )
            .unwrap(),
            (640, 384)
        );
        assert!(pixel_size(
            80,
            24,
            Some(CellPixelSize {
                width: u16::MAX,
                height: 16
            })
        )
        .is_err());
        assert!(pixel_size(
            80,
            24,
            Some(CellPixelSize {
                width: 8,
                height: u16::MAX
            })
        )
        .is_err());
        assert!(pixel_size(
            80,
            24,
            Some(CellPixelSize {
                width: 0,
                height: 16
            })
        )
        .is_err());
    }
}
