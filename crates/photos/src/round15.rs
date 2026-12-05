//! Photos round 15: iCloud shared albums and the sync
//! queue behind them.
//!
//! A shared album has one owner and many participants.
//! `SharedAlbum15` enforces the roles: only the owner
//! invites, removes, and toggles the public link;
//! accepted contributors add assets and comments;
//! viewers look. An asset's contributor (or the owner)
//! may remove it. Invitations move invited, accepted,
//! declined; removed participants lose access at once.
//!
//! `SyncQueue15` moves bytes for the library: uploads
//! and downloads queue by priority, large transfers
//! defer on cellular connections unless the user
//! allows them, failures retry with exponential
//! backoff, and progress is byte-accurate. Conflicts
//! resolve by change token: a remote change with a
//! newer token wins over a local edit, and a deletion
//! tombstone beats an edit at the same token.

/// A participant's role in a shared album.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareRole15 {
    Owner,
    Contributor,
    Viewer,
}

/// A participant's invitation state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticipantStatus15 {
    Invited,
    Accepted,
    Declined,
    Removed,
}

/// One participant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Participant15 {
    pub user: String,
    pub role: ShareRole15,
    pub status: ParticipantStatus15,
}

/// One asset in a shared album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedAsset15 {
    pub id: u64,
    pub contributor: String,
    pub likes: Vec<String>,
    pub comments: Vec<(String, String)>,
}

/// An iCloud shared album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedAlbum15 {
    pub id: String,
    pub title: String,
    pub participants: Vec<Participant15>,
    pub assets: Vec<SharedAsset15>,
    pub public_link: bool,
    pub subscribers_can_post: bool,
    pub comments_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareError15 {
    NotOwner { user: String },
    NotParticipant { user: String },
    NotAccepted { user: String },
    CannotPost { user: String },
    AlreadyParticipant { user: String },
    UnknownAsset { id: u64 },
    DuplicateAsset { id: u64 },
    CannotRemoveAsset { user: String },
    CommentsDisabled,
    OwnerCannotLeave,
    NotInvited { user: String },
}

impl SharedAlbum15 {
    pub fn new15(id: &str, title: &str, owner: &str) -> Self {
        SharedAlbum15 {
            id: id.into(),
            title: title.into(),
            participants: vec![Participant15 {
                user: owner.into(),
                role: ShareRole15::Owner,
                status: ParticipantStatus15::Accepted,
            }],
            assets: Vec::new(),
            public_link: false,
            subscribers_can_post: true,
            comments_enabled: true,
        }
    }

    fn participant15(&self, user: &str) -> Option<&Participant15> {
        self.participants.iter().find(|p| p.user == user)
    }

    fn participant_mut15(&mut self, user: &str) -> Option<&mut Participant15> {
        self.participants.iter_mut().find(|p| p.user == user)
    }

    fn require_owner15(&self, user: &str) -> Result<(), ShareError15> {
        match self.participant15(user) {
            Some(p) if p.role == ShareRole15::Owner => Ok(()),
            _ => Err(ShareError15::NotOwner { user: user.into() }),
        }
    }

    fn require_accepted15(&self, user: &str) -> Result<&Participant15, ShareError15> {
        let p = self
            .participant15(user)
            .ok_or_else(|| ShareError15::NotParticipant { user: user.into() })?;
        if p.status != ParticipantStatus15::Accepted {
            return Err(ShareError15::NotAccepted { user: user.into() });
        }
        Ok(p)
    }

    /// Invite a participant. Owner only; a user who
    /// already holds a live invitation or membership
    /// refuses, a removed or declined user may be
    /// re-invited.
    pub fn invite15(
        &mut self,
        by: &str,
        user: &str,
        role: ShareRole15,
    ) -> Result<(), ShareError15> {
        self.require_owner15(by)?;
        if let Some(p) = self.participant_mut15(user) {
            match p.status {
                ParticipantStatus15::Invited | ParticipantStatus15::Accepted => {
                    return Err(ShareError15::AlreadyParticipant { user: user.into() });
                }
                ParticipantStatus15::Declined | ParticipantStatus15::Removed => {
                    p.status = ParticipantStatus15::Invited;
                    p.role = role;
                    return Ok(());
                }
            }
        }
        self.participants.push(Participant15 {
            user: user.into(),
            role,
            status: ParticipantStatus15::Invited,
        });
        Ok(())
    }

    pub fn accept15(&mut self, user: &str) -> Result<(), ShareError15> {
        let p = self
            .participant_mut15(user)
            .ok_or_else(|| ShareError15::NotParticipant { user: user.into() })?;
        if p.status != ParticipantStatus15::Invited {
            return Err(ShareError15::NotInvited { user: user.into() });
        }
        p.status = ParticipantStatus15::Accepted;
        Ok(())
    }

    pub fn decline15(&mut self, user: &str) -> Result<(), ShareError15> {
        let p = self
            .participant_mut15(user)
            .ok_or_else(|| ShareError15::NotParticipant { user: user.into() })?;
        if p.status != ParticipantStatus15::Invited {
            return Err(ShareError15::NotInvited { user: user.into() });
        }
        p.status = ParticipantStatus15::Declined;
        Ok(())
    }

    /// Remove a participant. The owner may remove
    /// anyone except themselves; a participant may
    /// remove themselves (leave).
    pub fn remove_participant15(&mut self, by: &str, user: &str) -> Result<(), ShareError15> {
        let target = self
            .participant15(user)
            .ok_or_else(|| ShareError15::NotParticipant { user: user.into() })?
            .clone();
        if target.role == ShareRole15::Owner {
            return Err(ShareError15::OwnerCannotLeave);
        }
        if by != user {
            self.require_owner15(by)?;
        }
        self.participant_mut15(user).unwrap().status = ParticipantStatus15::Removed;
        Ok(())
    }

    /// Add an asset. Accepted owners and contributors
    /// may post when subscribers can post; viewers
    /// never post.
    pub fn add_asset15(&mut self, by: &str, asset_id: u64) -> Result<(), ShareError15> {
        let p = self.require_accepted15(by)?.clone();
        let can_post = p.role == ShareRole15::Owner
            || (p.role == ShareRole15::Contributor && self.subscribers_can_post);
        if !can_post {
            return Err(ShareError15::CannotPost { user: by.into() });
        }
        if self.assets.iter().any(|a| a.id == asset_id) {
            return Err(ShareError15::DuplicateAsset { id: asset_id });
        }
        self.assets.push(SharedAsset15 {
            id: asset_id,
            contributor: by.into(),
            likes: Vec::new(),
            comments: Vec::new(),
        });
        Ok(())
    }

    /// Remove an asset: its contributor or the owner.
    pub fn remove_asset15(&mut self, by: &str, asset_id: u64) -> Result<(), ShareError15> {
        let idx = self
            .assets
            .iter()
            .position(|a| a.id == asset_id)
            .ok_or(ShareError15::UnknownAsset { id: asset_id })?;
        let is_owner = matches!(
            self.participant15(by),
            Some(p) if p.role == ShareRole15::Owner
        );
        if !is_owner && self.assets[idx].contributor != by {
            return Err(ShareError15::CannotRemoveAsset { user: by.into() });
        }
        self.assets.remove(idx);
        Ok(())
    }

    /// Like an asset. Likes toggle: liking twice
    /// unlikes.
    pub fn toggle_like15(&mut self, by: &str, asset_id: u64) -> Result<bool, ShareError15> {
        self.require_accepted15(by)?;
        let asset = self
            .assets
            .iter_mut()
            .find(|a| a.id == asset_id)
            .ok_or(ShareError15::UnknownAsset { id: asset_id })?;
        if let Some(pos) = asset.likes.iter().position(|u| u == by) {
            asset.likes.remove(pos);
            Ok(false)
        } else {
            asset.likes.push(by.into());
            Ok(true)
        }
    }

    pub fn comment15(
        &mut self,
        by: &str,
        asset_id: u64,
        text: &str,
    ) -> Result<(), ShareError15> {
        if !self.comments_enabled {
            return Err(ShareError15::CommentsDisabled);
        }
        self.require_accepted15(by)?;
        let asset = self
            .assets
            .iter_mut()
            .find(|a| a.id == asset_id)
            .ok_or(ShareError15::UnknownAsset { id: asset_id })?;
        asset.comments.push((by.into(), text.into()));
        Ok(())
    }

    pub fn set_public_link15(&mut self, by: &str, on: bool) -> Result<(), ShareError15> {
        self.require_owner15(by)?;
        self.public_link = on;
        Ok(())
    }

    /// Accepted participants who may view the album.
    pub fn viewers15(&self) -> Vec<&str> {
        self.participants
            .iter()
            .filter(|p| p.status == ParticipantStatus15::Accepted)
            .map(|p| p.user.as_str())
            .collect()
    }

    /// Assets contributed by one user.
    pub fn assets_by15(&self, user: &str) -> Vec<u64> {
        self.assets
            .iter()
            .filter(|a| a.contributor == user)
            .map(|a| a.id)
            .collect()
    }
}

/// Suggest shared albums from face groups: assets
/// sharing at least one person cluster into a
/// suggestion per person with at least `min_assets`
/// assets, sorted by asset count descending.
pub fn suggest_shares15(
    assets: &[(u64, Vec<String>)],
    min_assets: usize,
) -> Vec<(String, Vec<u64>)> {
    let mut by_person: Vec<(String, Vec<u64>)> = Vec::new();
    for (id, people) in assets {
        for person in people {
            match by_person.iter_mut().find(|(p, _)| p == person) {
                Some((_, ids)) => {
                    if !ids.contains(id) {
                        ids.push(*id);
                    }
                }
                None => by_person.push((person.clone(), vec![*id])),
            }
        }
    }
    by_person.retain(|(_, ids)| ids.len() >= min_assets);
    by_person.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    by_person
}

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind15 {
    Upload,
    Download,
}

/// One queued transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer15 {
    pub asset_id: u64,
    pub kind: TransferKind15,
    pub bytes: u64,
    pub transferred: u64,
    /// Higher runs first.
    pub priority: u32,
    pub attempts: u32,
    pub next_attempt_at: u64,
    pub done: bool,
}

/// The sync queue for one library.
#[derive(Debug, Default)]
pub struct SyncQueue15 {
    transfers: Vec<Transfer15>,
    pub allow_cellular: bool,
    /// Transfers larger than this defer on cellular.
    pub cellular_limit_bytes: u64,
}

impl SyncQueue15 {
    pub fn new15() -> Self {
        SyncQueue15 {
            transfers: Vec::new(),
            allow_cellular: false,
            cellular_limit_bytes: 10 * 1024 * 1024,
        }
    }

    /// Queue a transfer. Queueing the same asset and
    /// direction twice keeps the first entry.
    pub fn enqueue15(&mut self, asset_id: u64, kind: TransferKind15, bytes: u64, priority: u32) {
        if self
            .transfers
            .iter()
            .any(|t| t.asset_id == asset_id && t.kind == kind && !t.done)
        {
            return;
        }
        self.transfers.push(Transfer15 {
            asset_id,
            kind,
            bytes,
            transferred: 0,
            priority,
            attempts: 0,
            next_attempt_at: 0,
            done: false,
        });
    }

    fn runnable15(&self, t: &Transfer15, on_cellular: bool, now: u64) -> bool {
        if t.done || now < t.next_attempt_at {
            return false;
        }
        if on_cellular && !self.allow_cellular && t.bytes > self.cellular_limit_bytes {
            return false;
        }
        true
    }

    /// The next transfer to run: highest priority among
    /// runnable ones, earliest queued on ties.
    pub fn next15(&self, on_cellular: bool, now: u64) -> Option<&Transfer15> {
        self.transfers
            .iter()
            .filter(|t| self.runnable15(t, on_cellular, now))
            .max_by_key(|t| t.priority)
    }

    /// Record progress; returns true when the transfer
    /// completed.
    pub fn progress15(&mut self, asset_id: u64, kind: TransferKind15, bytes: u64) -> bool {
        if let Some(t) = self
            .transfers
            .iter_mut()
            .find(|t| t.asset_id == asset_id && t.kind == kind && !t.done)
        {
            t.transferred = (t.transferred + bytes).min(t.bytes);
            if t.transferred >= t.bytes {
                t.done = true;
                return true;
            }
        }
        false
    }

    /// Record a failure: the next attempt waits
    /// 2^attempts seconds (capped at 300), and
    /// progress is kept for resume.
    pub fn fail15(&mut self, asset_id: u64, kind: TransferKind15, now: u64) {
        if let Some(t) = self
            .transfers
            .iter_mut()
            .find(|t| t.asset_id == asset_id && t.kind == kind && !t.done)
        {
            t.attempts += 1;
            let wait = (1u64 << t.attempts.min(9)).min(300);
            t.next_attempt_at = now + wait;
        }
    }

    /// (done, total) transfer counts.
    pub fn counts15(&self) -> (usize, usize) {
        (
            self.transfers.iter().filter(|t| t.done).count(),
            self.transfers.len(),
        )
    }

    /// Bytes still to move across unfinished transfers.
    pub fn pending_bytes15(&self) -> u64 {
        self.transfers
            .iter()
            .filter(|t| !t.done)
            .map(|t| t.bytes - t.transferred)
            .sum()
    }

    /// Transfers deferred by the cellular policy.
    pub fn deferred_on_cellular15(&self) -> Vec<u64> {
        self.transfers
            .iter()
            .filter(|t| !t.done && !self.allow_cellular && t.bytes > self.cellular_limit_bytes)
            .map(|t| t.asset_id)
            .collect()
    }
}

/// A library change carrying a sync token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change15 {
    pub asset_id: u64,
    pub token: u64,
    pub deleted: bool,
}

/// Resolve a local change against a remote change for
/// the same asset. The higher token wins; at equal
/// tokens a deletion beats an edit. Returns the
/// winning change.
pub fn resolve_conflict15(local: Change15, remote: Change15) -> Change15 {
    if remote.token > local.token {
        remote
    } else if local.token > remote.token {
        local
    } else if remote.deleted {
        remote
    } else {
        local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album15() -> SharedAlbum15 {
        let mut a = SharedAlbum15::new15("album1", "Trip", "owner");
        a.invite15("owner", "ana", ShareRole15::Contributor).unwrap();
        a.invite15("owner", "bob", ShareRole15::Viewer).unwrap();
        a.accept15("ana").unwrap();
        a.accept15("bob").unwrap();
        a
    }

    #[test]
    fn invite_accept_and_roles() {
        let mut a = SharedAlbum15::new15("x", "T", "owner");
        assert_eq!(
            a.invite15("ana", "bob", ShareRole15::Viewer),
            Err(ShareError15::NotOwner { user: "ana".into() })
        );
        a.invite15("owner", "ana", ShareRole15::Contributor).unwrap();
        assert_eq!(
            a.invite15("owner", "ana", ShareRole15::Viewer),
            Err(ShareError15::AlreadyParticipant { user: "ana".into() })
        );
        // Invited but not accepted cannot post.
        assert_eq!(
            a.add_asset15("ana", 1),
            Err(ShareError15::NotAccepted { user: "ana".into() })
        );
        a.accept15("ana").unwrap();
        a.add_asset15("ana", 1).unwrap();
        assert_eq!(a.assets_by15("ana"), vec![1]);
        assert_eq!(a.viewers15(), vec!["owner", "ana"]);
    }

    #[test]
    fn decline_and_reinvite() {
        let mut a = SharedAlbum15::new15("x", "T", "owner");
        a.invite15("owner", "ana", ShareRole15::Viewer).unwrap();
        a.decline15("ana").unwrap();
        assert_eq!(
            a.accept15("ana"),
            Err(ShareError15::NotInvited { user: "ana".into() })
        );
        a.invite15("owner", "ana", ShareRole15::Contributor).unwrap();
        a.accept15("ana").unwrap();
        a.add_asset15("ana", 5).unwrap();
    }

    #[test]
    fn viewers_cannot_post_and_owner_toggles() {
        let mut a = album15();
        assert_eq!(
            a.add_asset15("bob", 1),
            Err(ShareError15::CannotPost { user: "bob".into() })
        );
        a.subscribers_can_post = false;
        assert_eq!(
            a.add_asset15("ana", 1),
            Err(ShareError15::CannotPost { user: "ana".into() })
        );
        a.add_asset15("owner", 1).unwrap();
        assert_eq!(
            a.set_public_link15("ana", true),
            Err(ShareError15::NotOwner { user: "ana".into() })
        );
        a.set_public_link15("owner", true).unwrap();
        assert!(a.public_link);
    }

    #[test]
    fn asset_removal_rules() {
        let mut a = album15();
        a.add_asset15("ana", 1).unwrap();
        a.add_asset15("owner", 2).unwrap();
        // Bob cannot remove Ana's asset.
        assert_eq!(
            a.remove_asset15("bob", 1),
            Err(ShareError15::CannotRemoveAsset { user: "bob".into() })
        );
        // Ana removes her own; the owner removes any.
        a.remove_asset15("ana", 1).unwrap();
        a.remove_asset15("owner", 2).unwrap();
        assert!(a.assets.is_empty());
        assert_eq!(
            a.remove_asset15("owner", 99),
            Err(ShareError15::UnknownAsset { id: 99 })
        );
        assert_eq!(
            a.add_asset15("ana", 3),
            Ok(())
        );
        assert_eq!(
            a.add_asset15("ana", 3),
            Err(ShareError15::DuplicateAsset { id: 3 })
        );
    }

    #[test]
    fn likes_toggle_and_comments_gate() {
        let mut a = album15();
        a.add_asset15("ana", 1).unwrap();
        assert!(a.toggle_like15("bob", 1).unwrap());
        assert!(!a.toggle_like15("bob", 1).unwrap());
        a.comment15("bob", 1, "nice").unwrap();
        assert_eq!(a.assets[0].comments.len(), 1);
        a.comments_enabled = false;
        assert_eq!(
            a.comment15("bob", 1, "again"),
            Err(ShareError15::CommentsDisabled)
        );
        assert_eq!(
            a.toggle_like15("stranger", 1),
            Err(ShareError15::NotParticipant {
                user: "stranger".into()
            })
        );
    }

    #[test]
    fn participant_removal_rules() {
        let mut a = album15();
        // Ana cannot remove Bob; the owner can.
        assert_eq!(
            a.remove_participant15("ana", "bob"),
            Err(ShareError15::NotOwner { user: "ana".into() })
        );
        a.remove_participant15("owner", "bob").unwrap();
        assert_eq!(
            a.add_asset15("bob", 1),
            Err(ShareError15::NotAccepted { user: "bob".into() })
        );
        // Ana leaves on her own.
        a.remove_participant15("ana", "ana").unwrap();
        // The owner cannot leave.
        assert_eq!(
            a.remove_participant15("owner", "owner"),
            Err(ShareError15::OwnerCannotLeave)
        );
    }

    #[test]
    fn share_suggestions_group_by_person() {
        let assets = vec![
            (1, vec!["ana".to_string(), "bob".to_string()]),
            (2, vec!["ana".to_string()]),
            (3, vec!["ana".to_string()]),
            (4, vec!["bob".to_string()]),
            (5, vec!["cy".to_string()]),
        ];
        let suggestions = suggest_shares15(&assets, 2);
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0].0, "ana");
        assert_eq!(suggestions[0].1, vec![1, 2, 3]);
        assert_eq!(suggestions[1].0, "bob");
    }

    #[test]
    fn sync_queue_priority_and_progress() {
        let mut q = SyncQueue15::new15();
        q.enqueue15(1, TransferKind15::Upload, 100, 1);
        q.enqueue15(2, TransferKind15::Upload, 50, 5);
        q.enqueue15(1, TransferKind15::Upload, 100, 9); // duplicate ignored
        assert_eq!(q.counts15(), (0, 2));
        assert_eq!(q.next15(false, 0).unwrap().asset_id, 2);
        assert!(!q.progress15(2, TransferKind15::Upload, 20));
        assert!(q.progress15(2, TransferKind15::Upload, 30));
        assert_eq!(q.counts15(), (1, 2));
        assert_eq!(q.pending_bytes15(), 100);
        assert_eq!(q.next15(false, 0).unwrap().asset_id, 1);
    }

    #[test]
    fn sync_queue_cellular_deferral() {
        let mut q = SyncQueue15::new15();
        q.cellular_limit_bytes = 100;
        q.enqueue15(1, TransferKind15::Download, 500, 5);
        q.enqueue15(2, TransferKind15::Download, 50, 1);
        // On cellular the large transfer defers.
        assert_eq!(q.next15(true, 0).unwrap().asset_id, 2);
        assert_eq!(q.deferred_on_cellular15(), vec![1]);
        // On Wi-Fi it runs first.
        assert_eq!(q.next15(false, 0).unwrap().asset_id, 1);
        q.allow_cellular = true;
        assert_eq!(q.next15(true, 0).unwrap().asset_id, 1);
        assert!(q.deferred_on_cellular15().is_empty());
    }

    #[test]
    fn sync_failures_back_off_and_resume() {
        let mut q = SyncQueue15::new15();
        q.enqueue15(1, TransferKind15::Upload, 100, 1);
        q.progress15(1, TransferKind15::Upload, 40);
        q.fail15(1, TransferKind15::Upload, 1000);
        assert!(q.next15(false, 1001).is_none());
        let next = q.next15(false, 1002).unwrap();
        assert_eq!(next.transferred, 40);
        assert_eq!(next.attempts, 1);
        q.fail15(1, TransferKind15::Upload, 1002);
        assert!(q.next15(false, 1005).is_none());
        assert!(q.next15(false, 1006).is_some());
    }

    #[test]
    fn conflict_resolution_prefers_token_then_deletion() {
        let edit = |token| Change15 {
            asset_id: 1,
            token,
            deleted: false,
        };
        let del = |token| Change15 {
            asset_id: 1,
            token,
            deleted: true,
        };
        assert_eq!(resolve_conflict15(edit(5), edit(7)), edit(7));
        assert_eq!(resolve_conflict15(edit(9), edit(7)), edit(9));
        assert_eq!(resolve_conflict15(edit(5), del(5)), del(5));
        assert_eq!(resolve_conflict15(del(5), edit(5)), del(5));
        assert_eq!(resolve_conflict15(del(3), edit(5)), edit(5));
    }
}
