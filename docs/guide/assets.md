# Upload models, textures and sounds

At the end, your own model, texture or sound is in the library of your network,
and you can use it in an item, a block, a piece of furniture or a creature. You
need the role **Developer**, **Administrator** or **Owner**. A **Builder** can
upload files, but not change items. To upload a world, see
[Add a map](maps.md).

## What you can upload

| File | Use it for |
| --- | --- |
| `.bbmodel` | A Blockbench project, with its textures and animations |
| `.png` | A picture for an item, a block or a font |
| `.ogg` | A sound of up to ten minutes, in the format Ogg Vorbis with one or two channels |
| `.json` | A Java model of a block or an item. Upload its pictures as well. |
| `.schem` | A building that you paste [in the game](build-commands.md#copy-and-paste). Upload it [from the command line](#from-the-command-line): Studio has no page for it. |

A file can have 32 MiB, a `.bbmodel` or `.json` 4 MiB. A network holds 512 MiB.
Pictures for items and blocks must be square, with a side of 16, 32, 64 pixels
and so on.

## Give an item a picture

1. In Studio, open **Content** and open or create an item.
2. Choose **Use a picture** and choose a square PNG with 16 to 512 pixels on
   each side.
3. Look at the preview. The item saves itself.
4. Choose **Publish 1 change**. Players get the item only after you
   [publish it](publish-content.md).

## Give an item a model

1. In Studio, open **Content** and open or create an item.
2. Choose **Use a model (.bbmodel or .json)**.
3. In the list of models, choose **Upload a new file…** and choose the file.
4. Choose **Save to library** or **Upload to library**. Atoll checks the file
   and says what is wrong if it cannot use it.
5. Look at the preview. The item saves itself.
6. Choose **Publish 1 change**, as for a picture.

Atoll gives the file a name in the library, such as
`custom:models/lantern.bbmodel`. To choose the name yourself, open **File
destination** first.

If a `.bbmodel` holds its own textures, you need to upload nothing else.

## Upload a model on its own

1. Open **Content**, then **More actions**, then **Model editor**.
2. Choose a `.bbmodel` file. The page shows the model and what Atoll found.
3. Choose **Save to library**.

## Replace a file

Open **File destination**, enter the name of the old file and switch on
**Replace an existing file at this path**. For a `.bbmodel` this also replaces
the textures inside it.

Items that already use the old file keep it until you choose the file again.
Pictures that a model finds by name are different: the next version of the
content that you publish takes the new picture.

## From the command line

Replace `your-sign-in-name`. Without `--handle` you sign in as `owner`. Replace
`net_...` with the ID from `atoll ops call network.list`. If that is refused,
ask the owner for the ID.

```sh
atoll auth login --handle your-sign-in-name
atoll ops upload lantern.bbmodel --path mynetwork:models/lantern.bbmodel --scope '{"network":"net_..."}'
```

Atoll guesses from the name of the file what it is for. To say it yourself, add
for example `--as item_texture`. `--replace` replaces a file. This command
cannot upload a picture for a font, because a font also needs the number of its
columns and rows. Use the operation `asset.register` for that.

[Upload files](../api/README.md#upload-files-and-manage-the-asset-library)
lists every check and the operations for programs.
