use bt_context::load_markdown_dir;
use bt_core::{InstructionDocument, Result};
use camino::{Utf8Path, Utf8PathBuf};
use std::collections::BTreeMap;
use std::fs;

#[derive(Clone, Debug)]
pub struct MarkdownInstructionResolver {
    core_prompt: InstructionDocument,
    conversation_prompt: Option<InstructionDocument>,
    provider_overlays: BTreeMap<String, InstructionDocument>,
    global_dir: Utf8PathBuf,
}

impl MarkdownInstructionResolver {
    pub(crate) fn installed(global_dir: Utf8PathBuf) -> Result<Self> {
        let prompts_dir = bt_core::data_dir().join("prompts");
        if std::env::var_os("BELLTOWER_DATA_DIR").is_some() || prompts_dir.is_dir() {
            return Self::new(global_dir, prompts_dir);
        }
        Ok(Self::bundled(global_dir))
    }

    fn bundled(global_dir: Utf8PathBuf) -> Self {
        // The same path selects the Markdown bytes and identifies them in the trace.
        macro_rules! prompt {
            ($path:literal) => {
                InstructionDocument {
                    source: concat!("builtin:data/prompts/", $path).to_owned(),
                    title: Utf8Path::new($path)
                        .file_stem()
                        .expect("prompt filename")
                        .to_owned(),
                    body: include_str!(concat!("../../../data/prompts/", $path)).to_owned(),
                }
            };
        }
        Self::from_documents(
            global_dir,
            prompt!("00-core.md"),
            Some(prompt!("00-conversation.md")),
            [
                prompt!("provider/anthropic.md"),
                prompt!("provider/openai-compatible.md"),
            ],
        )
    }

    pub fn new(global_dir: Utf8PathBuf, prompts_dir: Utf8PathBuf) -> Result<Self> {
        let core_prompt = load_required_markdown_file(&prompts_dir.join("00-core.md"))?;
        let conversation_path = prompts_dir.join("00-conversation.md");
        let conversation_prompt = conversation_path
            .exists()
            .then(|| load_required_markdown_file(&conversation_path))
            .transpose()?;
        Ok(Self::from_documents(
            global_dir,
            core_prompt,
            conversation_prompt,
            load_markdown_dir(&prompts_dir.join("provider"))?,
        ))
    }

    fn from_documents(
        global_dir: Utf8PathBuf,
        core_prompt: InstructionDocument,
        conversation_prompt: Option<InstructionDocument>,
        overlays: impl IntoIterator<Item = InstructionDocument>,
    ) -> Self {
        Self {
            global_dir,
            core_prompt,
            conversation_prompt,
            provider_overlays: overlays
                .into_iter()
                .map(|doc| (doc.title.clone(), doc))
                .collect(),
        }
    }

    pub fn resolve(&self, project_root: Option<&Utf8Path>) -> Result<Vec<InstructionDocument>> {
        let mut docs = Vec::new();
        docs.extend(load_markdown_dir(&self.global_dir)?);

        if let Some(project_root) = project_root {
            docs.extend(load_markdown_dir(&project_root.join(".belltower/skills"))?);
        }

        docs.sort_by(|left, right| left.source.cmp(&right.source));
        Ok(docs)
    }
    #[must_use]
    pub fn core_prompt(&self, tools_available: bool) -> InstructionDocument {
        if !tools_available && let Some(prompt) = &self.conversation_prompt {
            return prompt.clone();
        }
        self.core_prompt.clone()
    }

    #[must_use]
    pub fn provider_overlay(&self, provider_family: &str) -> Option<InstructionDocument> {
        self.provider_overlays.get(provider_family).cloned()
    }
}

fn load_required_markdown_file(path: &Utf8Path) -> Result<InstructionDocument> {
    if !path.exists() {
        return Err(bt_core::BelltowerError::Config(format!(
            "required prompt asset `{path}` is missing"
        )));
    }

    let body = fs::read_to_string(path)?;
    let title = path
        .file_stem()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "instruction".to_owned());
    Ok(InstructionDocument {
        source: path.to_string(),
        title,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::MarkdownInstructionResolver;
    use camino::Utf8PathBuf;
    use std::fs;
    use tempfile::TempDir;

    fn write(path: &std::path::Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, content).expect("write");
    }

    #[test]
    fn resolver_loads_prompt_assets_and_instruction_dirs_deterministically() {
        let temp = TempDir::new().expect("tempdir");
        let root = Utf8PathBuf::from_path_buf(temp.path().to_path_buf()).expect("utf8");
        let global_dir = root.join("global");
        let prompts_dir = root.join("prompts");
        let project_root = root.join("project");

        write(prompts_dir.join("00-core.md").as_std_path(), "Core rules");
        write(
            prompts_dir
                .join("provider/openai-compatible.md")
                .as_std_path(),
            "Provider notes",
        );
        write(
            global_dir.join("20-global.md").as_std_path(),
            "Global guidance",
        );
        write(
            project_root
                .join(".belltower/skills/10-project.md")
                .as_std_path(),
            "Project guidance",
        );

        let resolver = MarkdownInstructionResolver::new(global_dir.clone(), prompts_dir.clone())
            .expect("resolver");
        let core = resolver.core_prompt(true);
        let overlay = resolver
            .provider_overlay("openai-compatible")
            .expect("overlay");
        let instructions = resolver.resolve(Some(&project_root)).expect("instructions");

        assert_eq!(core.body, "Core rules");
        assert_eq!(resolver.core_prompt(false), core);
        assert_eq!(overlay.body, "Provider notes");
        assert_eq!(
            instructions
                .into_iter()
                .map(|doc| doc.title)
                .collect::<Vec<_>>(),
            vec!["20-global".to_owned(), "10-project".to_owned()]
        );
    }

    #[test]
    fn resolver_requires_core_prompt_asset() {
        let temp = TempDir::new().expect("tempdir");
        let root = Utf8PathBuf::from_path_buf(temp.path().to_path_buf()).expect("utf8");
        let error = MarkdownInstructionResolver::new(root.join("global"), root.join("prompts"))
            .expect_err("missing core");

        assert!(error.to_string().contains("00-core.md"));
    }

    #[test]
    fn bundled_defaults_match_the_shipped_markdown_and_all_provider_overlays() {
        let prompts = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/prompts");
        let bundled = MarkdownInstructionResolver::bundled(Utf8PathBuf::default());
        let source = MarkdownInstructionResolver::new(Utf8PathBuf::default(), prompts)
            .expect("shipped Markdown");
        let check = |binary: &bt_core::InstructionDocument, file: &bt_core::InstructionDocument| {
            assert_eq!(binary.title, file.title);
            assert_eq!(binary.body, file.body);
            let relative = binary
                .source
                .strip_prefix("builtin:")
                .expect("bundled source");
            assert!(camino::Utf8Path::new(&file.source).ends_with(relative));
        };
        for tools in [false, true] {
            check(&bundled.core_prompt(tools), &source.core_prompt(tools));
        }
        assert!(
            bundled
                .provider_overlays
                .keys()
                .eq(source.provider_overlays.keys())
        );
        for (family, overlay) in &source.provider_overlays {
            check(&bundled.provider_overlays[family], overlay);
        }
    }
}
