use std::path::{Path, PathBuf};

use gpui::{App, AsyncApp, Context, PathPromptOptions, WeakEntity};

use super::PreviewDeck;

pub(super) enum Open {
    File,
    Folder,
    Either,
}

type Choice<T> = Result<Option<T>, String>;

pub(super) fn open(
    cx: &App,
    kind: Open,
    prompt: &str,
) -> impl Future<Output = Choice<PathBuf>> + use<> {
    let chooser = paths(cx, kind, false, prompt);
    async move { Ok(chooser.await?.and_then(|paths| paths.into_iter().next())) }
}

pub(super) fn multiple(
    cx: &App,
    prompt: &str,
) -> impl Future<Output = Choice<Vec<PathBuf>>> + use<> {
    paths(cx, Open::Either, true, prompt)
}

fn paths(
    cx: &App,
    kind: Open,
    multiple: bool,
    prompt: &str,
) -> impl Future<Output = Choice<Vec<PathBuf>>> + use<> {
    let chooser = cx.prompt_for_paths(PathPromptOptions {
        files: !matches!(kind, Open::Folder),
        directories: !matches!(kind, Open::File),
        multiple,
        prompt: Some(prompt.to_owned().into()),
    });
    async move {
        chooser
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())
    }
}

pub(super) fn save(
    cx: &App,
    catalog: &Path,
    suggested: &str,
) -> impl Future<Output = Choice<PathBuf>> + use<> {
    let folder = catalog
        .parent()
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| Path::new("."));
    let extension = Path::new(suggested)
        .extension()
        .map(std::ffi::OsStr::to_os_string);
    let chooser = cx.prompt_for_new_path(folder, Some(suggested));
    async move {
        let path = chooser
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        Ok(path.map(|mut path| {
            if path.extension().is_none()
                && let Some(extension) = extension
            {
                path.set_extension(extension);
            }
            path
        }))
    }
}

pub(super) fn work<T: Send + 'static, E: std::fmt::Display + 'static>(
    chooser: impl Future<Output = Choice<PathBuf>> + 'static,
    work: impl FnOnce(PathBuf) -> Result<T, E> + Send + 'static,
) -> impl AsyncFnOnce(&WeakEntity<PreviewDeck>, &mut AsyncApp) -> Choice<T> + 'static {
    async move |_, cx: &mut AsyncApp| {
        let Some(path) = chooser.await? else {
            return Ok(None);
        };
        cx.background_executor()
            .spawn(async move { work(path).map(Some).map_err(|error| error.to_string()) })
            .await
    }
}

pub(super) fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> impl AsyncFnOnce(&WeakEntity<PreviewDeck>, &mut AsyncApp) -> T + 'static {
    async move |_, cx: &mut AsyncApp| cx.background_executor().spawn(async move { work() }).await
}

impl PreviewDeck {
    pub(super) fn run_task<T: 'static>(
        &mut self,
        work: impl AsyncFnOnce(&WeakEntity<Self>, &mut AsyncApp) -> T + 'static,
        finish: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let result = work(&view, cx).await;
            let _ = view.update(cx, |deck, cx| {
                finish(deck, result, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
