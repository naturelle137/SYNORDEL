//! Small pictures for the tiles of image objects. Another component decodes
//! them, so a broken file cannot harm the desktop.

use alloc::rc::Rc;

use synordel_appkit::contracts::common::Size;
use synordel_appkit::contracts::storage::object_store::Access;
use synordel_appkit::contracts::storage::{ObjectInfo, VersionId};
use synordel_appkit::ui::Picture;
use synordel_objects_ui::content;

use crate::contexts::AUTHOR;
use crate::shell::Shell;

/// Logical size of the picture in a tile.
pub const WIDTH: i32 = 56;
pub const HEIGHT: i32 = 40;

/// What is known about the picture of an object, for one version of it.
pub type Preview = (VersionId, Option<Picture>);

impl Shell {
    /// Has the pictures of the current context decoded that are not known yet.
    pub(crate) fn load_previews(self: &Rc<Self>) {
        if self.previewing.replace(true) {
            // The running task looks again when it is done.
            return;
        }
        self.spawn(|shell| async move {
            while let Some(object) = shell.next_preview() {
                let picture = shell.decode(&object).await;
                let preview = (object.head, picture);
                shell.change(|state| state.previews.insert(object.id, preview));
            }
            shell.previewing.set(false);
        });
    }

    fn next_preview(&self) -> Option<Rc<ObjectInfo>> {
        let state = self.state.borrow();
        let known = |member: &&Rc<ObjectInfo>| {
            let preview = state.previews.get(&member.id);
            preview.is_some_and(|(head, _)| *head == member.head)
        };
        let members = &state.current()?.members;
        let mut images = members.iter().filter(|m| m.kind.starts_with("image/"));
        images.find(|member| !known(member)).cloned()
    }

    async fn decode(&self, object: &ObjectInfo) -> Option<Picture> {
        let store = self.links.storage.client().await?;
        let access = Access {
            read: true,
            ..Access::default()
        };
        let data = store.open(object.id, access, AUTHOR).await.ok()?;
        let scale = self.state.borrow().preferences.scale;
        // The tile shows the middle; a wide picture has to be high enough.
        let limit = Size {
            width: WIDTH as u32 * 2 * scale / 100,
            height: HEIGHT as u32 * 2 * scale / 100,
        };
        let data = data.into_client();
        let decoded = content::decode(&self.links.decoder, &data, None, Some(limit));
        // Without a picture the tile keeps its symbol.
        decoded.await.ok().map(|decoded| decoded.picture)
    }
}
