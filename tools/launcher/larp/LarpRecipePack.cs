using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

// The portable format stores only typed graphics state and shader references.
// Shader containers are written only by the local resolver, outside the pack.
internal static class LarpRecipePack {
    internal static readonly string[] Names={"created-pipelines.bin","slow-pipelines.bin","all-pipelines.bin"};
    internal const string ShaderFile="created-shaders.bin";
    const string Magic="NDRLARP1", PrivateMagic="NDRPRIV1", Recipes="VICPSOS1";
    static readonly Dictionary<uint,uint> StateSizes=new Dictionary<uint,uint> {
        {8,328},{9,4},{10,44},{11,52},{13,4},{14,4},{15,36},{16,4},{17,8},{21,56}
    };
    static void Require(bool ok,string message="Invalid larp pipeline recipe data.") {if(!ok)throw new InvalidDataException(message);}
    static byte[] Exact(BinaryReader input,int length) {var data=input.ReadBytes(length);Require(data.Length==length);return data;}
    static void Header(BinaryReader input,string text) {Require(Encoding.ASCII.GetString(Exact(input,text.Length))==text,"Unrecognized larp recipe format.");}
    static void CheckBody(byte[] body,HashSet<ulong> shaders) {
        using(var input=new BinaryReader(new MemoryStream(body,false))) {
            int count=input.ReadByte(), stages=0;
            Require(count>=1&&count<=8);
            for(int i=0;i<count;i++) {
                int stage=input.ReadByte();Require(stage<8&&(stages&(1<<stage))==0);
                stages|=1<<stage;shaders.Add(input.ReadUInt64());
            }
            int graphics=input.ReadByte();
            Require(graphics==0?stages==(1<<5):graphics==1&&(stages&(1<<5))==0);
            while(graphics==1&&input.BaseStream.Position<input.BaseStream.Length) {
                uint kind=input.ReadUInt32(),length=input.ReadUInt32(),size;
                Require(length<=input.BaseStream.Length-input.BaseStream.Position);
                if(kind!=12) {Require(StateSizes.TryGetValue(kind,out size)&&length==size);Exact(input,(int)length);continue;}
                using(var layout=new BinaryReader(new MemoryStream(Exact(input,(int)length),false))) {
                    uint elements=layout.ReadUInt32();Require(elements<=32);
                    for(uint j=0;j<elements;j++) {
                        uint n=layout.ReadUInt32();Require(n>0&&n<=layout.BaseStream.Length-layout.BaseStream.Position);
                        Require(Exact(layout,(int)n).All(c=>c>=32&&c<=126));Exact(layout,24);
                    }
                    Require(layout.BaseStream.Position==layout.BaseStream.Length);
                }
            }
            Require(input.BaseStream.Position==input.BaseStream.Length);
        }
    }
    static void TransferCatalog(BinaryReader input,BinaryWriter output,long length,HashSet<ulong> shaders) {
        Require(length>8&&length<=input.BaseStream.Length-input.BaseStream.Position);
        long end=input.BaseStream.Position+length;
        Header(input,Recipes);output.Write(Encoding.ASCII.GetBytes(Recipes));
        while(input.BaseStream.Position<end) {
            Require(end-input.BaseStream.Position>=4);
            uint n=input.ReadUInt32();Require(n>0&&n<=128*1024&&n<=end-input.BaseStream.Position);
            byte[] body=Exact(input,(int)n);CheckBody(body,shaders);output.Write(n);output.Write(body);
        }
    }
    static byte[] TitleId(string title) {using(var file=File.OpenRead(title))using(var hash=SHA256.Create())return hash.ComputeHash(file);}
    internal static void Export(string catalog,string title,string pack) {
        Plain(catalog);
        var paths=Names.Select(n=>Path.Combine(catalog,n)).ToArray();
        Require(File.Exists(paths[0]),"No startup recipe list to export.");
        var temp=pack+"."+Guid.NewGuid().ToString("N");
        try {
            using(var output=new BinaryWriter(new FileStream(temp,FileMode.CreateNew))) {
                output.Write(Encoding.ASCII.GetBytes(Magic));output.Write(TitleId(title));
                for(int i=0;i<paths.Length;i++) {
                    if(!File.Exists(paths[i])){output.Write(0L);continue;}
                    Plain(paths[i]);
                    using(var input=new BinaryReader(File.OpenRead(paths[i]))) {
                        output.Write(input.BaseStream.Length);
                        TransferCatalog(input,output,input.BaseStream.Length,new HashSet<ulong>());
                    }
                }
            }
            File.Move(temp,pack,true);
        } finally {if(File.Exists(temp))File.Delete(temp);}
    }

    static readonly string[] PrivateFiles=new[]{ShaderFile}.Concat(Names).ToArray();
    internal static void ExportPrivate(string catalog,string title,string target) {
        Plain(catalog);
        Require(PrivateFiles.Take(2).All(n=>File.Exists(Path.Combine(catalog,n))),"No startup recipes and shader inputs to back up.");
        var stage=target+"."+Guid.NewGuid().ToString("N");
        try {
            using(var output=new BinaryWriter(new FileStream(stage,FileMode.CreateNew))) {
                output.Write(Encoding.ASCII.GetBytes(PrivateMagic));output.Write(TitleId(title));
                foreach(string name in PrivateFiles) {
                    string path=Path.Combine(catalog,name);
                    if(!File.Exists(path)){output.Write(0L);continue;}
                    Plain(path);
                    using var input=File.OpenRead(path);
                    output.Write(input.Length);
                    input.CopyTo(output.BaseStream);
                }
            }
            File.Move(stage,target,true);
        } finally {if(File.Exists(stage))File.Delete(stage);}
    }

    internal static void StagePrivate(string pack,string title,string stage) {
        Plain(pack);
        using var input=new BinaryReader(File.OpenRead(pack));
        Header(input,PrivateMagic);
        Require(Exact(input,32).SequenceEqual(TitleId(title)),"This private backup is for a different title executable.");
        var buffer=new byte[128*1024];
        foreach(string name in PrivateFiles) {
            long remaining=input.ReadInt64();
            Require(remaining>=0&&remaining<=input.BaseStream.Length-input.BaseStream.Position,"Incomplete private recipe backup.");
            if(remaining==0)continue;
            using var output=new FileStream(Path.Combine(stage,name),FileMode.CreateNew);
            while(remaining>0) {
                int count=(int)Math.Min(remaining,buffer.Length);
                input.BaseStream.ReadExactly(buffer.AsSpan(0,count));output.Write(buffer,0,count);remaining-=count;
            }
        }
        Require(input.BaseStream.Position==input.BaseStream.Length,"Unexpected data at the end of the private backup.");
    }

    static void Plain(string path) {
        Require((File.GetAttributes(path)&FileAttributes.ReparsePoint)==0,"Recipe transfer cannot follow a link: "+path);
    }

    static void MergeRecords(string path, string tag, BinaryWriter output, HashSet<string> seen, bool inputs) {
        Plain(path);
        using var reader=new BinaryReader(File.OpenRead(path));
        Header(reader,tag);
        var references=new HashSet<ulong>();
        while(reader.BaseStream.Position<reader.BaseStream.Length) {
            Require(reader.BaseStream.Length-reader.BaseStream.Position>=4,"Incomplete recipe record in "+Path.GetFileName(path));
            uint size=reader.ReadUInt32();
            Require(size>0&&size<=int.MaxValue&&size<=reader.BaseStream.Length-reader.BaseStream.Position&&(inputs||size<=128*1024),"Invalid record length in "+Path.GetFileName(path));
            byte[] body=Exact(reader,(int)size);
            if(!inputs) {references.Clear();CheckBody(body,references);}
            if(seen.Add(Convert.ToHexString(SHA256.HashData(body)))) {output.Write(size);output.Write(body);}
        }
    }

    // Recipe records refer to shaders by hash, not by their position in the
    // catalog. Combine the input records first, then each named recipe scope.
    // Stage/validate every file before replacing any destination file.
    internal static void Merge(string source,string destination) {
        Plain(source);
        Require(File.Exists(Path.Combine(source,Names[0]))&&File.Exists(Path.Combine(source,ShaderFile)),"The recipe folder is missing its startup recipes or shader inputs.");
        string parent=Path.GetDirectoryName(destination);
        Directory.CreateDirectory(parent);Plain(parent);
        Directory.CreateDirectory(destination);Plain(destination);
        string stage=Directory.CreateDirectory(Path.Combine(destination,"transfer-"+Guid.NewGuid().ToString("N"))).FullName;
        var pending=new List<string>();
        var replaced=new List<(string Name,bool Existed)>();
        bool keepStage=false;
        try {
            foreach(string name in new[]{ShaderFile}.Concat(Names)) {
                string from=Path.Combine(source,name),to=Path.Combine(destination,name);
                if(!File.Exists(from))continue;
                if(File.Exists(to)&&string.Equals(Path.GetFullPath(from),Path.GetFullPath(to),StringComparison.OrdinalIgnoreCase))continue;
                bool inputs=name==ShaderFile;
                string tag=inputs?"VICPSHD1":Recipes;
                var seen=new HashSet<string>(StringComparer.Ordinal);
                int oldCount;
                bool exists=File.Exists(to);
                using(var output=new BinaryWriter(new FileStream(Path.Combine(stage,name),FileMode.CreateNew))) {
                    output.Write(Encoding.ASCII.GetBytes(tag));
                    if(exists)MergeRecords(to,tag,output,seen,inputs);
                    oldCount=seen.Count;
                    MergeRecords(from,tag,output,seen,inputs);
                }
                if(!exists||seen.Count!=oldCount)pending.Add(name);
            }
            foreach(string name in pending) {
                string from=Path.Combine(stage,name),to=Path.Combine(destination,name);
                bool exists=File.Exists(to);
                if(exists)File.Replace(from,to,from+".previous");else File.Move(from,to);
                replaced.Add((name,exists));
            }
        } catch(Exception transferError) {
            try {
                foreach(var entry in replaced.AsEnumerable().Reverse()) {
                    string to=Path.Combine(destination,entry.Name);
                    if(entry.Existed)File.Move(Path.Combine(stage,entry.Name+".previous"),to,true);else File.Delete(to);
                }
            } catch(Exception rollbackError) {
                keepStage=true;
                throw new IOException("Recipe transfer failed and could not be rolled back. Recovery files were kept in "+stage,new AggregateException(transferError,rollbackError));
            }
            throw;
        } finally {if(!keepStage)Directory.Delete(stage,true);}
    }
    internal static void Stage(string pack,string title,string stage,string refs) {
        var shaders=new HashSet<ulong>();
        using(var input=new BinaryReader(File.OpenRead(pack))) {
            Header(input,Magic);
            Require(Exact(input,32).SequenceEqual(TitleId(title)),"This recipe pack is for a different title executable.");
            foreach(var name in Names) {
                long size=input.ReadInt64();
                if(size==0&&name!=Names[0])continue;
                using(var output=new BinaryWriter(new FileStream(Path.Combine(stage,name),FileMode.CreateNew)))
                    TransferCatalog(input,output,size,shaders);
            }
            Require(input.BaseStream.Position==input.BaseStream.Length);
        }
        File.WriteAllLines(refs,shaders.OrderBy(x=>x).Select(x=>x.ToString("x16",CultureInfo.InvariantCulture)));
    }
    internal static void Test(string temp) {
        var source=Directory.CreateDirectory(Path.Combine(temp,"portable-source")).FullName;
        var stage=Directory.CreateDirectory(Path.Combine(temp,"portable-stage")).FullName;
        var title=Path.Combine(temp,"portable-title");File.WriteAllText(title,"fixture");
        var pack=Path.Combine(temp,"portable.vlarp");var refs=Path.Combine(temp,"portable-refs");
        var catalog=Path.Combine(source,Names[0]);
        using(var output=new BinaryWriter(File.Create(catalog))) {
            output.Write(Encoding.ASCII.GetBytes(Recipes));output.Write(11);output.Write((byte)1);output.Write((byte)5);output.Write(9UL);output.Write((byte)0);
        }
        File.WriteAllText(Path.Combine(source,"created-shaders.bin"),"not portable");
        Export(source,title,pack);Stage(pack,title,stage,refs);
        Require(File.ReadAllBytes(catalog).SequenceEqual(File.ReadAllBytes(Path.Combine(stage,Names[0])))&&
            File.ReadAllLines(refs).SequenceEqual(new[]{"0000000000000009"})&&new FileInfo(pack).Length==87);
        File.WriteAllText(Path.Combine(source,ShaderFile),"VICPSHD1");
        var privatePack=Path.Combine(temp,"private.ndrecipes");
        var privateStage=Directory.CreateDirectory(Path.Combine(temp,"private-stage")).FullName;
        ExportPrivate(source,title,privatePack);ExportPrivate(source,title,privatePack);
        StagePrivate(privatePack,title,privateStage);
        Require(File.ReadAllBytes(catalog).SequenceEqual(File.ReadAllBytes(Path.Combine(privateStage,Names[0]))));
        File.WriteAllText(Path.Combine(stage,ShaderFile),"VICPSHD1");
        File.WriteAllText(Path.Combine(stage,"compiled"),"keep");
        using(var output=new BinaryWriter(new FileStream(catalog,FileMode.Append))) {
            output.Write(11);output.Write((byte)1);output.Write((byte)5);output.Write(10UL);output.Write((byte)0);
        }
        Merge(source,stage);Merge(source,stage);
        Require(File.ReadAllBytes(catalog).SequenceEqual(File.ReadAllBytes(Path.Combine(stage,Names[0])))&&
            File.ReadAllText(Path.Combine(stage,"compiled"))=="keep","Merge lost or duplicated recipes or changed the compiled cache.");
        File.WriteAllText(title,"different");
        bool refused=false;try{Stage(pack,title,stage,refs);}catch(InvalidDataException){refused=true;}
        Require(refused,"Recipe pack accepted a different title.");
        File.AppendAllText(catalog,"DXBC");refused=false;
        try{Export(source,title,pack+".bad");}catch(InvalidDataException){refused=true;}
        Require(refused&&!File.Exists(pack+".bad"),"Malformed catalog was exported.");
        refused=false;
        try{Merge(source,stage);}catch(InvalidDataException){refused=true;}
        Require(refused&&new FileInfo(Path.Combine(stage,Names[0])).Length==38,"A bad import modified an existing catalog.");
    }
}
