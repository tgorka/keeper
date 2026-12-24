import { describe, expect, it } from "vitest";
import { type GoogleAddress, googleAddressLabel, parseGoogleAddress } from "./google-address";

describe("parseGoogleAddress (Story 4.2, C4-REQ-06)", () => {
  const validCases: readonly {
    name: string;
    url: string;
    expected: GoogleAddress;
  }[] = [
    // Google Docs
    {
      name: "Docs /edit",
      url: "https://docs.google.com/document/d/1abcDEF_234-xyz/edit",
      expected: {
        kind: "file",
        id: "1abcDEF_234-xyz",
        include: "file:1abcDEF_234-xyz",
        service: "docs",
      },
    },
    {
      name: "Docs bare /d/<id>",
      url: "https://docs.google.com/document/d/1abcDEF_234",
      expected: {
        kind: "file",
        id: "1abcDEF_234",
        include: "file:1abcDEF_234",
        service: "docs",
      },
    },
    {
      name: "Docs with /u/0/ after service",
      url: "https://docs.google.com/document/u/0/d/1abcDEF_234/edit",
      expected: {
        kind: "file",
        id: "1abcDEF_234",
        include: "file:1abcDEF_234",
        service: "docs",
      },
    },
    {
      name: "Docs with /u/2/ before service",
      url: "https://docs.google.com/u/2/document/d/1abcDEF_234/edit",
      expected: {
        kind: "file",
        id: "1abcDEF_234",
        include: "file:1abcDEF_234",
        service: "docs",
      },
    },
    {
      name: "Docs /copy with query and fragment",
      url: "https://docs.google.com/document/d/1abcDEF_234/copy?usp=sharing&tab=t.0#heading=h.1",
      expected: {
        kind: "file",
        id: "1abcDEF_234",
        include: "file:1abcDEF_234",
        service: "docs",
      },
    },
    {
      name: "Docs with Workspace /a/<domain>/ prefix",
      url: "https://docs.google.com/a/example.org/document/d/1wsDoc_99/edit",
      expected: {
        kind: "file",
        id: "1wsDoc_99",
        include: "file:1wsDoc_99",
        service: "docs",
      },
    },
    {
      name: "Docs with surrounding whitespace and uppercase host",
      url: "  https://DOCS.GOOGLE.COM/document/d/1caseHost/edit  ",
      expected: {
        kind: "file",
        id: "1caseHost",
        include: "file:1caseHost",
        service: "docs",
      },
    },

    // Google Sheets
    {
      name: "Sheets /edit with gid fragment",
      url: "https://docs.google.com/spreadsheets/d/1sheetXYZ-99/edit#gid=12345",
      expected: {
        kind: "file",
        id: "1sheetXYZ-99",
        include: "file:1sheetXYZ-99",
        service: "sheets",
      },
    },
    {
      name: "Sheets with /u/1/ and query",
      url: "https://docs.google.com/spreadsheets/u/1/d/1sheetXYZ/edit?usp=drive_link&gid=0#gid=0",
      expected: {
        kind: "file",
        id: "1sheetXYZ",
        include: "file:1sheetXYZ",
        service: "sheets",
      },
    },
    {
      name: "Sheets /copy with query",
      url: "https://docs.google.com/spreadsheets/d/1sheetCopy/copy?usp=sharing",
      expected: {
        kind: "file",
        id: "1sheetCopy",
        include: "file:1sheetCopy",
        service: "sheets",
      },
    },

    // Google Slides
    {
      name: "Slides /edit with slide fragment",
      url: "https://docs.google.com/presentation/d/1slides_999/edit#slide=id.p",
      expected: {
        kind: "file",
        id: "1slides_999",
        include: "file:1slides_999",
        service: "slides",
      },
    },
    {
      name: "Slides with /u/3/ and /present",
      url: "https://docs.google.com/presentation/u/3/d/1slides_999/present?usp=sharing",
      expected: {
        kind: "file",
        id: "1slides_999",
        include: "file:1slides_999",
        service: "slides",
      },
    },

    // Google Forms
    {
      name: "Forms editable /d/<id>/edit",
      url: "https://docs.google.com/forms/d/1formEditId_42/edit",
      expected: {
        kind: "file",
        id: "1formEditId_42",
        include: "file:1formEditId_42",
        service: "forms",
      },
    },
    {
      name: "Forms /u/0/d/<id>/viewform (non-/e/ Drive file id)",
      url: "https://docs.google.com/forms/u/0/d/1formFileId_42/viewform?usp=sf_link",
      expected: {
        kind: "file",
        id: "1formFileId_42",
        include: "file:1formFileId_42",
        service: "forms",
      },
    },

    // Google Drive files
    {
      name: "Drive /file/d/<id>/view",
      url: "https://drive.google.com/file/d/1driveFile_A1/view?usp=sharing",
      expected: {
        kind: "file",
        id: "1driveFile_A1",
        include: "file:1driveFile_A1",
        service: "drive",
      },
    },
    {
      name: "Drive /file/u/1/d/<id>/view",
      url: "https://drive.google.com/file/u/1/d/1driveFile_A2/view",
      expected: {
        kind: "file",
        id: "1driveFile_A2",
        include: "file:1driveFile_A2",
        service: "drive",
      },
    },
    {
      name: "Drive /u/2/file/d/<id>/preview",
      url: "https://drive.google.com/u/2/file/d/1driveFile_A3/preview#page=2",
      expected: {
        kind: "file",
        id: "1driveFile_A3",
        include: "file:1driveFile_A3",
        service: "drive",
      },
    },
    {
      name: "Drive /open?id=<id>",
      url: "https://drive.google.com/open?id=1openFileId_9",
      expected: {
        kind: "file",
        id: "1openFileId_9",
        include: "file:1openFileId_9",
        service: "drive",
      },
    },
    {
      name: "Drive /u/1/open?id=<id> with extra query and fragment",
      url: "https://drive.google.com/u/1/open?usp=drive_fs&id=1openFileId_10#top",
      expected: {
        kind: "file",
        id: "1openFileId_10",
        include: "file:1openFileId_10",
        service: "drive",
      },
    },
    {
      name: "Docs /open?id=<id>",
      url: "https://docs.google.com/open?id=1docsOpenId_11",
      expected: {
        kind: "file",
        id: "1docsOpenId_11",
        include: "file:1docsOpenId_11",
        service: "drive",
      },
    },
    {
      name: "Drive /uc?id=<id>&export=download",
      url: "https://drive.google.com/uc?id=1ucDownload_12&export=download",
      expected: {
        kind: "file",
        id: "1ucDownload_12",
        include: "file:1ucDownload_12",
        service: "drive",
      },
    },

    // Google Drive folders & shared drives
    {
      name: "Drive folder",
      url: "https://drive.google.com/drive/folders/1folderId_01",
      expected: {
        kind: "folder",
        id: "1folderId_01",
        include: "folder:1folderId_01",
        service: "drive",
      },
    },
    {
      name: "Drive folder with /u/0/, query and fragment",
      url: "https://drive.google.com/drive/u/0/folders/1folderId_02?usp=sharing&resourcekey=0-abc#list",
      expected: {
        kind: "folder",
        id: "1folderId_02",
        include: "folder:1folderId_02",
        service: "drive",
      },
    },
    {
      name: "Drive mobile folder",
      url: "https://drive.google.com/drive/mobile/folders/1mobileFolder_03",
      expected: {
        kind: "folder",
        id: "1mobileFolder_03",
        include: "folder:1mobileFolder_03",
        service: "drive",
      },
    },
    {
      name: "Drive shared drive /drive/shared-drives/<id>",
      url: "https://drive.google.com/drive/shared-drives/0AA_SharedDrive1",
      expected: {
        kind: "folder",
        id: "0AA_SharedDrive1",
        include: "folder:0AA_SharedDrive1",
        service: "drive",
      },
    },
    {
      name: "Drive shared drive with /u/1/",
      url: "https://drive.google.com/drive/u/1/shared-drives/0AA_SharedDrive2?usp=sharing",
      expected: {
        kind: "folder",
        id: "0AA_SharedDrive2",
        include: "folder:0AA_SharedDrive2",
        service: "drive",
      },
    },
    {
      name: "Drive legacy team-drives/<id>",
      url: "https://drive.google.com/drive/u/0/team-drives/0AA_TeamDrive3",
      expected: {
        kind: "folder",
        id: "0AA_TeamDrive3",
        include: "folder:0AA_TeamDrive3",
        service: "drive",
      },
    },
    {
      name: "Drive /folderview?id=<id>",
      url: "https://drive.google.com/folderview?id=1folderView_04&usp=sharing",
      expected: {
        kind: "folder",
        id: "1folderView_04",
        include: "folder:1folderView_04",
        service: "drive",
      },
    },
    {
      name: "Drive folder with 128-character id (contract max)",
      url: `https://drive.google.com/drive/folders/${"A".repeat(128)}`,
      expected: {
        kind: "folder",
        id: "A".repeat(128),
        include: `folder:${"A".repeat(128)}`,
        service: "drive",
      },
    },
  ];

  it.each(validCases)("recognises $name", ({ url, expected }) => {
    expect(parseGoogleAddress(url)).toEqual(expected);
  });

  const rejectedCases: readonly { name: string; url: string }[] = [
    // Published URLs without a usable Drive file id
    {
      name: "published Doc (/d/e/2PACX-.../pub)",
      url: "https://docs.google.com/document/d/e/2PACX-1vSomePublishToken/pub",
    },
    {
      name: "published Sheet (/d/e/2PACX-.../pubhtml)",
      url: "https://docs.google.com/spreadsheets/d/e/2PACX-1vSomePublishToken/pubhtml",
    },
    {
      name: "published Slides (/d/e/2PACX-.../pub)",
      url: "https://docs.google.com/presentation/d/e/2PACX-1vSomePublishToken/pub?start=false",
    },
    {
      name: "published Doc with /u/0/",
      url: "https://docs.google.com/document/u/0/d/e/2PACX-1vSomePublishToken/pub",
    },
    {
      name: "public Form responder link (/forms/d/e/<responderId>/viewform)",
      url: "https://docs.google.com/forms/d/e/1FAIpQLSeSomeResponderId/viewform",
    },
    {
      name: "public Form responder link with /u/0/",
      url: "https://docs.google.com/forms/u/0/d/e/1FAIpQLSeSomeResponderId/viewform",
    },
    {
      name: "published 2PACX token even without /e/",
      url: "https://docs.google.com/document/d/2PACX-1vSomePublishToken/pub",
    },
    {
      name: "Drive /open?id= with 2PACX publish token",
      url: "https://drive.google.com/open?id=2PACX-1vSomePublishToken",
    },

    // Non-HTTPS schemes
    {
      name: "http Docs URL",
      url: "http://docs.google.com/document/d/1abcDEF/edit",
    },
    {
      name: "http Drive URL",
      url: "http://drive.google.com/drive/folders/1folderId",
    },
    {
      name: "javascript scheme look-alike",
      url: "javascript:https://docs.google.com/document/d/1abcDEF/edit",
    },

    // Other hosts and host look-alikes
    {
      name: "other host with identical path",
      url: "https://example.org/document/d/1abcDEF/edit",
    },
    {
      name: "look-alike host docs.google.com.example.org",
      url: "https://docs.google.com.example.org/document/d/1abcDEF/edit",
    },
    {
      name: "look-alike host drive.google.com.example.org",
      url: "https://drive.google.com.example.org/drive/folders/1folderId",
    },
    {
      name: "look-alike prefix subdomain fake-docs.google.com",
      url: "https://fake-docs.google.com/document/d/1abcDEF/edit",
    },
    {
      name: "other google.com service host",
      url: "https://mail.google.com/document/d/1abcDEF/edit",
    },
    {
      name: "trailing dot host",
      url: "https://docs.google.com./document/d/1abcDEF/edit",
    },
    {
      name: "explicit port on host",
      url: "https://docs.google.com:8443/document/d/1abcDEF/edit",
    },
    {
      name: "backslash host confusion",
      url: "https://docs.google.com\\@example.org/document/d/1abcDEF/edit",
    },
    {
      name: "embedded Google URL in query of another host",
      url: "https://example.org/?url=https://docs.google.com/document/d/1abcDEF/edit",
    },

    // User info before the host
    {
      name: "username before host",
      url: "https://user@docs.google.com/document/d/1abcDEF/edit",
    },
    {
      name: "username and password before host",
      url: "https://user:pass@docs.google.com/document/d/1abcDEF/edit",
    },
    {
      name: "empty user info (@) before host",
      url: "https://@docs.google.com/document/d/1abcDEF/edit",
    },
    {
      name: "docs.google.com as username for another host",
      url: "https://docs.google.com@example.org/document/d/1abcDEF/edit",
    },

    // Foreign characters or invalid IDs
    {
      name: "id with dot",
      url: "https://docs.google.com/document/d/1abc.def/edit",
    },
    {
      name: "id with dollar sign",
      url: "https://docs.google.com/document/d/1abc$def/edit",
    },
    {
      name: "id with percent-encoded space",
      url: "https://docs.google.com/document/d/1abc%20def/edit",
    },
    {
      name: "id with non-ASCII character",
      url: "https://docs.google.com/document/d/1abcé/edit",
    },
    {
      name: "id with colon",
      url: "https://docs.google.com/document/d/file:1abc/edit",
    },
    {
      name: "id exceeding 128 characters",
      url: `https://docs.google.com/document/d/${"a".repeat(129)}/edit`,
    },
    {
      name: "empty id segment",
      url: "https://docs.google.com/document/d//edit",
    },
    {
      name: "open?id= with dot",
      url: "https://drive.google.com/open?id=1abc.def",
    },
    {
      name: "open?id= with plus sign",
      url: "https://drive.google.com/open?id=1abc+def",
    },
    {
      name: "open?id= with percent encoding",
      url: "https://drive.google.com/open?id=1abc%41def",
    },
    {
      name: "open?id= empty",
      url: "https://drive.google.com/open?id=",
    },
    {
      name: "open without id parameter",
      url: "https://drive.google.com/open?usp=sharing",
    },
    {
      name: "open with duplicate id parameters",
      url: "https://drive.google.com/open?id=1first&id=2second",
    },

    // Non-document Google pages / malformed paths
    {
      name: "Docs homepage / create",
      url: "https://docs.google.com/document/create",
    },
    {
      name: "Drive my-drive root",
      url: "https://drive.google.com/drive/my-drive",
    },
    {
      name: "Drive shared-drives index without id",
      url: "https://drive.google.com/drive/shared-drives",
    },
    {
      name: "Drive folders without id",
      url: "https://drive.google.com/drive/u/0/folders/",
    },
    {
      name: "non-numeric /u/<n>/ segment",
      url: "https://docs.google.com/document/u/zero/d/1abcDEF/edit",
    },
    {
      name: "multiple words (not a single address)",
      url: "https://docs.google.com/document/d/1abcDEF/edit and notes",
    },
    {
      name: "empty string",
      url: "",
    },
  ];

  it.each(rejectedCases)("rejects $name", ({ url }) => {
    expect(parseGoogleAddress(url)).toBeNull();
  });

  it("formats readable labels for each Google service and kind", () => {
    expect(
      googleAddressLabel({ kind: "file", id: "1a", include: "file:1a", service: "docs" }),
    ).toBe("Google Docs document");
    expect(
      googleAddressLabel({ kind: "file", id: "1a", include: "file:1a", service: "sheets" }),
    ).toBe("Google Sheets spreadsheet");
    expect(
      googleAddressLabel({ kind: "file", id: "1a", include: "file:1a", service: "slides" }),
    ).toBe("Google Slides presentation");
    expect(
      googleAddressLabel({ kind: "file", id: "1a", include: "file:1a", service: "forms" }),
    ).toBe("Google Forms form");
    expect(
      googleAddressLabel({ kind: "file", id: "1a", include: "file:1a", service: "drive" }),
    ).toBe("Google Drive file");
    expect(
      googleAddressLabel({ kind: "folder", id: "1a", include: "folder:1a", service: "drive" }),
    ).toBe("Google Drive folder");
  });
});
