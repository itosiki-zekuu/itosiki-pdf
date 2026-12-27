# Itosiki PDF

[日本語](README.md) · [Privacy](PRIVACY.md) · [Security](SECURITY.md) · [Build](BUILD.md)

A Windows 10/11 x64 PDF reader and editor built in Rust with GPUI. The interface is in Japanese. Reading, editing and running saved macros work offline.

## Pick a package

Choose [setup.exe](ItosikiPDF-1.0.0-beta.16-setup.exe) for Start menu integration and update checks, or [portable.zip](ItosikiPDF-1.0.0-beta.16-portable.zip) to keep settings beside the app without automatic update checks. Neither requires administrator privileges. Check the SHA-256 value against [SHA256SUMS.txt](SHA256SUMS.txt) before running. The files are not code-signed, so Windows SmartScreen shows a warning. Extract the entire ZIP before opening `ItosikiPDF.exe`.

## Try it on a copy

- Press **T** to select a table, adjust the cell boundaries and copy or export to Excel.
- Press **L** to calibrate the scale of a drawing using a known length.
- Press **F11** to record edits. Preview them on a sample, then apply them to a folder. A macro can collect fields from multiple PDFs into one workbook.
- Run `./itosiki.exe mcp --config` from the program folder to see the configuration for an MCP client. The client may send text and page images to an external AI service. Review generated macros before registering them.

**Beta limitations.** Save under a new name and verify the result. There is no OCR. Text drawn as paths cannot be edited as text. Area redaction does not remove attachments, bookmarks or all metadata. See [the Japanese guide](packaging/使い方.txt) and [the license terms](LICENSE.md).

## Contributing

Reports and suggestions need no CLA. For code, documentation or translations, see the [contribution guide](CONTRIBUTING.md) and [CLA](CLA.en.md).

## License

This is source-available software, not open source. The Japanese text of [LICENSE.md](LICENSE.md) is the governing text; the points below are a guide only.

- **Free of charge** for personal use, research, education and internal business use by organizations of any size. You may read and modify the source for these purposes.
- **Your output is yours.** PDFs, images, tables and macros you make may be used, delivered and sold freely.
- **Unmodified copies** may be passed on free of charge and non-commercially, as the complete official package.
- **A prior written agreement is required** to sell or rent the software, distribute modified versions, bundle or embed it in another product, OS or device, or let third parties use its processing functions through a service, even if the service is free and earns no revenue. Delivering finished documents alone does not require a separate agreement.
- **Contributions are welcome.** You may publish modified source as needed to propose changes to the official repository.
- Third-party components remain under their own licenses.
- Provided as is, without warranty.
