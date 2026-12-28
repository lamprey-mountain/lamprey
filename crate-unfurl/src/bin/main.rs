use clap::{Parser, Subcommand};
use lamprey_unfurl::{
    DirectMediaPlugin, JsonLdPlugin, MicrodataPlugin, OpengraphPlugin, Unfurler,
    YouTubePlugin, plugin::wikipedia::WikipediaPlugin, unfurler::PrettyEmbedGeneration,
};
use url::Url;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let args = Args::parse();

    match args.command {
        Command::Unfurl { url } => {
            let unfurler = Unfurler::builder()
                .add_plugin(WikipediaPlugin::default())
                .add_plugin(YouTubePlugin::default())
                .add_plugin(DirectMediaPlugin::default())
                .add_plugin(OpengraphPlugin::default())
                .add_plugin(JsonLdPlugin::default())
                .add_plugin(MicrodataPlugin::default())
                .build()
                .expect("failed to build unfurler");
            match unfurler.unfurl(&url).await {
                Ok(embeds) => {
                    if embeds.is_empty() {
                        println!("no embeds found");
                    } else {
                        println!("found {} embeds", embeds.len());
                        for e in embeds {
                            println!("{:#?}", PrettyEmbedGeneration(&e));
                        }
                    }
                }
                Err(err) => println!("error while unfurling: {err:?}"),
            }
        }
    }

    Ok(())
}

#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// unfurl a url
    Unfurl { url: Url },
}
