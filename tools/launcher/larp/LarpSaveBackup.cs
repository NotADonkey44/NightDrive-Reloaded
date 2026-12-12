using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Text;

internal static class LarpSaveBackup {
    const string Marker="night-drive-save-backup";
    static readonly byte[] Version=Encoding.ASCII.GetBytes("Night Drive saves v1\n");
    static readonly StringComparer Names=StringComparer.OrdinalIgnoreCase;
    static bool TitleId(string name) => name.Length==8&&name.All(Uri.IsHexDigit);

    static void Plain(string path) {
        if((File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0)
            throw new IOException("Save backup and restore cannot follow links: "+path);
    }
    static void Segment(string name) {
        string stem=name.Split('.')[0].TrimEnd().ToUpperInvariant();
        bool device=stem is "CON" or "PRN" or "AUX" or "NUL" or "CONIN$" or "CONOUT$" ||
            (stem.Length==4&&(stem.StartsWith("COM",StringComparison.Ordinal)||stem.StartsWith("LPT",StringComparison.Ordinal))&&"0123456789¹²³".Contains(stem[3]));
        if(name.Length==0||name.EndsWith(' ')||name.EndsWith('.')||name.IndexOfAny(Path.GetInvalidFileNameChars())>=0||device)
            throw new IOException("Invalid name in save backup: "+name);
    }
    static IEnumerable<string> Files(string folder) {
        Plain(folder);
        foreach(string file in Directory.EnumerateFiles(folder)) { Plain(file); Segment(Path.GetFileName(file)); yield return file; }
        foreach(string sub in Directory.EnumerateDirectories(folder)) {
            Segment(Path.GetFileName(sub));
            foreach(string file in Files(sub))yield return file;
        }
    }
    static List<(string Name,string Path)> Collect(string data) {
        var result=new List<(string,string)>();
        if(!Directory.Exists(data))return result;
        Plain(data);
        foreach(string title in Directory.EnumerateDirectories(data)) {
            string id=Path.GetFileName(title);
            if(!TitleId(id))continue;
            Plain(title);
            string saves=Path.Combine(title,"saves");
            if(!Directory.Exists(saves))continue;

            foreach(string file in Files(saves))result.Add((id+"/saves/"+Path.GetRelativePath(saves,file).Replace('\\','/'),file));
        }
        return result;
    }
    internal static int Export(string session,string file) {
        Plain(session);
        string data=Path.Combine(session,"data");
        if(Path.GetFullPath(file).StartsWith(data+Path.DirectorySeparatorChar,StringComparison.OrdinalIgnoreCase))
            throw new IOException("Save the backup outside the session’s data folder.");
        var files=Collect(data);
        if(files.Count==0)throw new IOException("No save files found for this session.");
        Write(file,files);
        return files.Count;
    }
    static void Write(string file,List<(string Name,string Path)> files) {
        string temp=file+"."+Guid.NewGuid().ToString("N");
        try {
            using(var stream=new FileStream(temp,FileMode.CreateNew)) {
                using(var zip=new ZipArchive(stream,ZipArchiveMode.Create,true)) {
                    using(var version=zip.CreateEntry(Marker).Open())version.Write(Version);
                    foreach(var item in files)zip.CreateEntryFromFile(item.Path,item.Name,CompressionLevel.Optimal);
                }
                stream.Flush(true);
            }
            if(File.Exists(file)) { Plain(file); File.Replace(temp,file,null); }
            else File.Move(temp,file);
        } finally { if(File.Exists(temp))File.Delete(temp); }
    }
    internal static (int Count,string Recovery) Restore(string session,string file) {
        Plain(session);
        string data=Path.Combine(session,"data"), work=Path.Combine(session,"save-restore-"+Guid.NewGuid().ToString("N"));
        if(Directory.Exists(data))Plain(data);
        Directory.CreateDirectory(work);
        bool preserve=false;
        var moved=new List<(string Target,string Old,bool Installed)>();
        try {
            var ids=new HashSet<string>(Names);
            var names=new HashSet<string>(Names);
            using(var zip=ZipFile.OpenRead(file)) {
                var version=zip.GetEntry(Marker);
                if(version==null||version.Length!=Version.Length)throw new IOException("This file is not a Night Drive save backup.");
                using(var src=version.Open()) {
                    var bytes=new byte[Version.Length]; src.ReadExactly(bytes);
                    if(!bytes.SequenceEqual(Version))throw new IOException("Unsupported Night Drive save backup version.");
                }
                foreach(var entry in zip.Entries) {
                    string name=entry.FullName;
                    if(!names.Add(name))throw new IOException("Duplicate path in save backup: "+name);
                    if(name==Marker)continue;
                    string[] parts=name.Split('/');
                    if(parts.Length<3||!TitleId(parts[0])||parts[1]!="saves")throw new IOException("Unexpected entry in save backup: "+name);
                    foreach(string part in parts)Segment(part);
                    string dest=Path.Combine(work,"new",Path.Combine(parts));
                    Directory.CreateDirectory(Path.GetDirectoryName(dest));
                    entry.ExtractToFile(dest);
                    if(new FileInfo(dest).Length!=entry.Length)throw new IOException("Incomplete file in save backup: "+name);
                    ids.Add(parts[0]);
                }
            }
            if(ids.Count==0)throw new IOException("The backup contains no save files.");
            foreach(string id in ids) {
                string title=Path.Combine(data,id),target=Path.Combine(title,"saves");
                if(Directory.Exists(title))Plain(title);
                if(Directory.Exists(target))Plain(target);
                if(File.Exists(title)||File.Exists(target))throw new IOException("A file is blocking the save folder: "+target);
            }
            var current=Collect(data).Where(x=>ids.Contains(x.Name.Split('/')[0])).ToList();
            string recovery=null;
            if(current.Count!=0) {
                recovery=Path.Combine(session,"saves-before-restore-"+DateTime.Now.ToString("yyyyMMdd-HHmmss")+"-"+Guid.NewGuid().ToString("N")+".ndsave");
                Write(recovery,current);
            }
            try {
                foreach(string id in ids) {
                    string target=Path.Combine(data,id,"saves"), old=Path.Combine(work,"old",id);
                    Directory.CreateDirectory(Path.GetDirectoryName(target));
                    if(Directory.Exists(target)) {
                        Directory.CreateDirectory(Path.GetDirectoryName(old));
                        Directory.Move(target,old);
                    } else old=null;
                    moved.Add((target,old,false));
                    Directory.Move(Path.Combine(work,"new",id,"saves"),target);
                    moved[^1]=(target,old,true);
                }
            } catch(Exception error) {
                try {
                    for(int i=moved.Count-1;i>=0;i--) {
                        var item=moved[i];
                        if(item.Installed)Directory.Delete(item.Target,true);
                        if(item.Old!=null)Directory.Move(item.Old,item.Target);
                    }
                } catch(Exception rollback) {
                    preserve=true;
                    throw new IOException("Restore was interrupted. Recovery files were kept at "+work+". "+rollback.Message,error);
                }
                throw;
            }
            return (names.Count-1,recovery);
        } finally { if(!preserve)Directory.Delete(work,true); }
    }

    internal static void Test(string scratch) {
        string session=Path.Combine(scratch,"archive-save-test"), data=Path.Combine(session,"data");
        string title=Path.Combine(data,"12345678"), saves=Path.Combine(title,"saves"), slot=Path.Combine(saves,"profile","slot");
        Directory.CreateDirectory(Path.GetDirectoryName(slot));
        File.WriteAllText(slot,"original");
        string settings=Path.Combine(title,"settings.ini"), backup=Path.Combine(scratch,"test.ndsave");
        File.WriteAllText(settings,"unchanged");
        File.WriteAllText(backup,"previous export");
        if(Export(session,backup)!=1)throw new Exception("Save export included unrelated data");
        string legacy=Path.Combine(saves,"new-slot");File.WriteAllText(legacy,"later save");File.WriteAllText(slot,"later progress");
        string other=Path.Combine(data,"87654321","saves","slot");
        Directory.CreateDirectory(Path.GetDirectoryName(other));File.WriteAllText(other,"other title");
        var restored=Restore(session,backup);
        if(restored.Count!=1||restored.Recovery==null||File.ReadAllText(slot)!="original"||File.Exists(legacy)||
            File.ReadAllText(settings)!="unchanged"||File.ReadAllText(other)!="other title")throw new Exception("Save restore did not replace exactly the intended saves");
        string empty=Directory.CreateDirectory(Path.Combine(scratch,"fresh-save-session")).FullName;
        var recovered=Restore(empty,restored.Recovery);
        if(recovered.Count!=2||recovered.Recovery!=null||File.ReadAllText(Path.Combine(empty,"data","12345678","saves","profile","slot"))!="later progress")
            throw new Exception("Recovery did not restore the replaced saves into a new session");
        string malformed=Path.Combine(scratch,"malformed.ndsave");
        using(var zip=ZipFile.Open(malformed,ZipArchiveMode.Create)) {
            using(var version=zip.CreateEntry(Marker).Open())version.Write(Version);
            using(var valid=zip.CreateEntry("12345678/saves/profile/slot").Open())valid.WriteByte(1);
            using(var bad=zip.CreateEntry("12345678/saves/../settings.ini").Open())bad.WriteByte(2);
        }
        bool rejected=false;
        try { Restore(session,malformed); } catch(IOException) { rejected=true; }
        if(!rejected||File.ReadAllText(slot)!="original"||File.ReadAllText(settings)!="unchanged"||Directory.GetDirectories(session,"save-restore-*").Length!=0)
            throw new Exception("An invalid backup changed saves or left scratch files");
    }
}
